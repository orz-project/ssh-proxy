#!/usr/bin/env python3
"""Exercise plain help, interactive completion, history and tagged echo without SSH."""

import argparse
import errno
import fcntl
import json
import os
import pathlib
import pty
import re
import select
import signal
import subprocess
import tempfile
import termios
import time


PROMPT = "[?] ssh-proxy> "
ANSI = re.compile(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-_])")
SGR = re.compile(rb"\x1b\[[0-9;]*m")
LOG_TAGS = ("[I]", "[D]", "[W]", "[E]")
TERMINAL_TAGS = ("[I]", "[+]", "[D]", "[W]", "[E]", "[?]")
TAG = re.compile(r"\[(?:I|\+|D|W|E|\?)\] ")
AGENT_HELP = """SSH Proxy relay agent

Usage: ssh-proxy-agent <COMMAND>

Commands:
    stdio   Run the framed control transport on stdio
    digest  Print agent version, size, and SHA-256 JSON

Options:
    -h, --help  Print help
    --version   Print version
"""


def assert_terminal_blocks(output):
    """Reject blank lines, orphan continuations and untrusted column-zero text."""
    lines = output.split("\n")
    if lines[-1] == "":
        lines.pop()
    have_head = False
    for line in lines:
        assert line.strip(), f"Blank terminal line: {output!r}"
        if line.startswith(tuple(tag + " " for tag in TERMINAL_TAGS)):
            have_head = True
        else:
            assert have_head and line.startswith("    "), f"Invalid terminal block: {output!r}"



def assert_plain_help(output, usage, multiline=True):
    """Help is the explicit exception to terminal tags and preserves its layout."""
    assert output.endswith("\n") and usage in output, output
    assert not ANSI.search(output), output
    assert not any(ord(character) < 32 and character != "\n" for character in output), output
    for line in output.splitlines():
        assert not TAG.match(line), f"Tagged help line: {line!r}"
        if line.startswith(" "):
            assert len(line) - len(line.lstrip(" ")) >= 4, f"Help indentation: {line!r}"
    if multiline:
        assert "\n\n" in output, f"Help lost blank-line separation:\n{output}"
        assert any(line.startswith("    --") for line in output.splitlines()), output


def help_output(executable, commands, flag, environment, timeout, agent=False):
    result = subprocess.run(
        [str(executable), *commands, *([flag] if flag else [])],
        stdin=subprocess.DEVNULL,
        capture_output=True,
        env=environment,
        timeout=timeout,
    )
    assert result.returncode == 0 and not result.stderr, result
    output = result.stdout.decode("utf-8")
    if agent:
        usage = "Usage: ssh-proxy-agent"
        multiline = False
        assert output == AGENT_HELP, output
    else:
        prefix = "用法：" if environment["SSH_PROXY_LANG"] == "zh" else "Usage: "
        usage = prefix + " ".join(("ssh-proxy", *commands))
        multiline = True
    assert_plain_help(output, usage, multiline)
    return output


def child_terminal():
    """Give the client its own controlling terminal and process group."""
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


class Terminal:
    def __init__(self, client, config, home, timeout, overrides=None):
        self.timeout = timeout
        self.master, self.slave = pty.openpty()
        self.original_mode = termios.tcgetattr(self.slave)
        self.transcript = bytearray()
        self.help_blocks = []
        self.help_cache = {}
        self.client = client
        self.process = None
        self.closed = False
        environment = {
            **os.environ,
            "SSH_PROXY_LANG": "en",
            "TERM": "xterm-256color",
            "NO_COLOR": "1",
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(home / ".config"),
            "XDG_STATE_HOME": str(home / ".local/state"),
        }
        for key, value in (overrides or {}).items():
            if value is None:
                environment.pop(key, None)
            else:
                environment[key] = value
        self.environment = environment
        try:
            self.process = subprocess.Popen(
                [str(client), "--config", str(config), "interactive"],
                stdin=self.slave,
                stdout=self.slave,
                stderr=self.slave,
                env=environment,
                preexec_fn=child_terminal,
            )
            os.set_blocking(self.master, False)
            self.expect(PROMPT)
        except BaseException:
            self.close()
            raise

    def text(self, start=0):
        return ANSI.sub("", self.transcript[start:].decode("utf-8", errors="replace")).replace("\r", "")

    def diagnostic(self, message):
        return AssertionError(f"{message}\n\nPTY transcript:\n{self.text()[-16000:]}")

    def assert_tagged_lines(self):
        """Only exact, explicitly expected help blocks may contain untagged text."""
        position = 0
        have_head = False
        for physical_line in self.text().splitlines(keepends=True):
            end = position + len(physical_line)
            line = physical_line.rstrip("\n")
            in_help = any(start <= position and end <= stop for start, stop in self.help_blocks)
            if in_help:
                have_head = False
            elif line.startswith(tuple(tag + " " for tag in TERMINAL_TAGS)):
                have_head = True
            elif not line.strip() or not (have_head and line.startswith("    ")):
                raise self.diagnostic(f"Invalid physical terminal block line: {line!r}")
            position = end

    def register_help(self, start, usage):
        """Match the entire plain help body, not a loose Usage-to-prompt range."""
        commands = tuple(usage.removeprefix("Usage: ssh-proxy").strip().split())
        if commands not in self.help_cache:
            self.help_cache[commands] = help_output(
                self.client, commands, "--help", self.environment, self.timeout
            )
        expected = self.help_cache[commands]
        # Keep escapes intact here: help must be uncolored even when the prompt
        # is colored. Only the PTY's physical CRLF conversion is normalized.
        raw = self.transcript[start:].decode("utf-8", errors="replace").replace("\r", "")
        if expected not in raw:
            raise self.diagnostic(f"Expected complete untagged, uncolored help for {commands!r}")
        output = self.text(start)
        position = len(self.text()) - len(output) + output.index(expected)
        self.help_blocks.append((position, position + len(expected)))

    def read_available(self, wait):
        ready, _, _ = select.select([self.master], [], [], max(0, wait))
        if not ready:
            return
        while True:
            try:
                chunk = os.read(self.master, 65536)
            except BlockingIOError:
                return
            except OSError as error:
                if error.errno == errno.EIO:
                    return
                raise
            if not chunk:
                return
            self.transcript.extend(chunk)

    def expect(self, marker, start=0, after=0):
        deadline = time.monotonic() + self.timeout
        while True:
            position = self.text(start).find(marker, after)
            if position != -1:
                return position + len(marker)
            if self.process.poll() is not None:
                self.read_available(0)
                position = self.text(start).find(marker, after)
                if position != -1:
                    return position + len(marker)
                raise self.diagnostic(
                    f"Client exited ({self.process.returncode}) while waiting for {marker!r}"
                )
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise self.diagnostic(f"Timed out waiting for {marker!r}")
            self.read_available(min(remaining, 0.1))

    def send(self, keys):
        if isinstance(keys, str):
            keys = keys.encode("utf-8")
        remaining = memoryview(keys)
        deadline = time.monotonic() + self.timeout
        while remaining:
            try:
                written = os.write(self.master, remaining)
                remaining = remaining[written:]
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise self.diagnostic("Timed out sending terminal input")
                select.select([], [self.master], [], 0.1)

    def command(self, keys, result):
        start = len(self.transcript)
        self.send(keys)
        result_end = self.expect(result, start=start)
        prompt_end = self.expect(PROMPT, start=start, after=result_end)
        if result.startswith("Usage: ssh-proxy"):
            self.register_help(start, result)
        return self.text(start)[:prompt_end]

    def finish(self, keys, expected_code):
        self.send(keys)
        deadline = time.monotonic() + self.timeout
        while self.process.poll() is None:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise self.diagnostic("Timed out waiting for the client to exit")
            self.read_available(min(remaining, 0.1))
        self.read_available(0)
        if self.process.returncode != expected_code:
            raise self.diagnostic(
                f"Expected exit code {expected_code}, got {self.process.returncode}"
            )
        restored_mode = termios.tcgetattr(self.slave)
        if restored_mode != self.original_mode:
            raise self.diagnostic(
                "Terminal mode was not restored on exit\n"
                f"Before: {self.original_mode!r}\nAfter:  {restored_mode!r}"
            )

    def close(self):
        if self.closed:
            return
        self.closed = True
        if self.process is not None and self.process.poll() is None:
            try:
                os.killpg(self.process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            self.process.wait(timeout=5)
        os.close(self.master)
        os.close(self.slave)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


def configuration(output):
    decoder = json.JSONDecoder()
    for match in re.finditer(r"\{", output):
        try:
            value, _ = decoder.raw_decode(output[match.start():])
        except json.JSONDecodeError:
            continue
        if isinstance(value, dict):
            return value
    raise AssertionError(f"No JSON object in command output:\n{output}")


def private_json(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")
    path.chmod(0o600)


def plain_help_smoke(client, agent, home, timeout):
    checks = 0
    commands = (
        (), ("interactive",), ("web",), ("publish",), ("connect",),
        ("list",), ("kill",), ("speed",), ("config",), ("config", "show"),
        ("agent",), ("agent", "check"), ("agent", "install"),
    )
    environment = {
        **os.environ,
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_STATE_HOME": str(home / ".local/state"),
        "NO_COLOR": "1",
    }
    for language in ("en", "zh"):
        environment["SSH_PROXY_LANG"] = language
        for command in commands:
            for flag in ("--help", "-h"):
                help_output(client, command, flag, environment, timeout)
                checks += 1
        help_output(client, (), None, environment, timeout)
        checks += 1

        # Help's exception must not spread to versions or argument errors.
        for arguments, code, stream, prefix in (
            (("--version",), 0, "stdout", "[I] ssh-proxy "),
            (("not-a-command",), 2, "stderr", "[E] "),
        ):
            result = subprocess.run(
                [str(client), *arguments], stdin=subprocess.DEVNULL,
                capture_output=True, env=environment, timeout=timeout,
            )
            output = getattr(result, stream).decode("utf-8")
            other = result.stderr if stream == "stdout" else result.stdout
            assert result.returncode == code and not other, result
            assert output.startswith(prefix), output
            assert_terminal_blocks(output)
            if code:
                assert "--help" not in output and "Hint" not in output, output
            assert not ANSI.search(output), output
            checks += 1

    if agent is not None:
        for flag in ("--help", "-h"):
            help_output(agent, (), flag, environment, timeout, agent=True)
            checks += 1
        result = subprocess.run(
            [str(agent), "--version"], stdin=subprocess.DEVNULL,
            capture_output=True, env=environment, timeout=timeout,
        )
        assert result.returncode == 0 and not result.stderr, result
        assert result.stdout.startswith(b"[I] ssh-proxy-agent "), result
        assert not SGR.search(result.stdout), result
        checks += 1
        for arguments in ((), ("invalid",)):
            result = subprocess.run(
                [str(agent), *arguments], stdin=subprocess.DEVNULL,
                capture_output=True, env=environment, timeout=timeout,
            )
            assert result.returncode == 1 and not result.stdout, result
            output = result.stderr.decode("utf-8")
            assert output == (
                "[E] Invalid arguments\n"
                "    Usage  ssh-proxy-agent stdio | digest | --version\n"
            ), output
            assert_terminal_blocks(output)
            assert not ANSI.search(output), output
            checks += 1
    return checks


def history_smoke(client, defaults, home, timeout):
    checks = 0
    up, down = b"\x1b[A", b"\x1b[B"
    prefix = b"config show --log-level "

    def level(terminal, keys, expected):
        output = terminal.command(keys, f'"log_level": "{expected}"')
        settings = configuration(output)
        assert settings["log_level"] == expected, output
        assert settings["web_port"] == 8821, settings
        assert "[E] " not in output, output
        return output

    with Terminal(client, defaults, home, timeout) as terminal:
        for expected in ("info", "warn"):
            level(terminal, prefix + expected.encode() + b" --json\r", expected)
            checks += 1

        # Start with an empty prompt: newest -> older -> newest must execute warn.
        level(terminal, up + up + down + b"\r", "warn")
        checks += 1

        # Recall warn, edit only its value in the middle of the line, then execute.
        level(
            terminal,
            up + b"\x01" + b"\x06" * len(prefix) + b"\x04" * 4 + b"debug\x05\r",
            "debug",
        )
        checks += 1

        # Down beyond the newest entry must restore the unsubmitted draft.
        level(terminal, prefix + b"error --json" + up + down + b"\r", "error")
        checks += 1

        # Consecutive duplicate commands and empty/whitespace lines must not add entries.
        level(terminal, prefix + b"error --json\r", "error")
        checks += 1
        for blank in (b"\r", b"    \r"):
            output = terminal.command(blank, "")
            assert '"log_level"' not in output and "[E] " not in output, output
            checks += 1
        level(terminal, up + up + b"\r", "debug")
        checks += 1

        # Complete "show" from inside the recalled token without damaging its suffix/options.
        level(terminal, up + b"\x01" + b"\x06" * len(b"config sh") + b"\t\x05\r", "debug")
        checks += 1
        terminal.finish(b"exit\r", 0)

    # A separate session starts empty; its first Up must not recall the prior debug command.
    with Terminal(client, defaults, home, timeout) as terminal:
        level(terminal, prefix + b"info --json" + up + b"\r", "info")
        checks += 1
        terminal.finish(up + b"\x03", 130)

    with Terminal(client, defaults, home, timeout) as terminal:
        level(terminal, prefix + b"warn --json\r", "warn")
        checks += 1
        # Recall, clear the command, then EOF; raw terminal modes must still be restored.
        terminal.finish(up + b"\x01\x0b\x04", 0)

    return checks


def single_line_smoke(client, defaults, home, timeout):
    checks = 0
    paste_start, paste_end = b"\x1b[200~", b"\x1b[201~"
    up, down = b"\x1b[A", b"\x1b[B"

    with Terminal(client, defaults, home, timeout) as terminal:
        # Pasted newlines are separators within ONE command, not submissions.
        # Inspect the echo before Enter: fixing only readline's returned value
        # or its history would leave an untagged "list" line in this transcript.
        start = len(terminal.transcript)
        terminal.send(paste_start + b"help\nlist" + paste_end)
        terminal.expect("help list", start=start)
        terminal.read_available(0.1)
        assert "Usage:" not in terminal.text(start), terminal.text(start)
        assert "\nlist" not in terminal.text(start), terminal.text(start)
        terminal.assert_tagged_lines()
        terminal.send(b"\r")
        result_end = terminal.expect("Usage: ssh-proxy list", start=start)
        terminal.expect(PROMPT, start=start, after=result_end)
        terminal.register_help(start, "Usage: ssh-proxy list")
        assert "MISSING_RELAY" not in terminal.text(start), terminal.text(start)
        terminal.assert_tagged_lines()
        checks += 1

        # CRLF and bare CR/LF share the same behavior. Flattening must happen
        # before rendering and before storing commands for Up/Down recall.
        for separators in (b"\r\n", b"\r", b"\n"):
            output = terminal.command(
                paste_start + b"config" + separators + b"show" + separators
                + b"--help" + paste_end + b"\r",
                "Usage: ssh-proxy config show",
            )
            assert "[E] " not in output, output
            terminal.assert_tagged_lines()
            checks += 1

        output = terminal.command(up + b"\r", "Usage: ssh-proxy config show")
        assert "[E] " not in output, output
        terminal.assert_tagged_lines()
        checks += 1

        # Quoted insert normally bypasses key handlers in Rustyline. Both
        # Ctrl+V and Ctrl+Q must make literal newline inert before its echo.
        for quote in (b"\x16", b"\x11"):
            for separator in (b"\n", b"\r"):
                output = terminal.command(
                    b"help" + quote + separator + b"list\r",
                    "Usage: ssh-proxy list",
                )
                assert "[E] " not in output, output
                terminal.assert_tagged_lines()
                checks += 1

        # The flattened paste must still be editable in the middle, and Down
        # must restore a single-line unsubmitted draft after recalling history.
        output = terminal.command(
            paste_start + b"he\nlp" + paste_end + b"\x01\x06\x06\x04\r",
            "Usage: ssh-proxy",
        )
        assert "[E] " not in output, output
        terminal.assert_tagged_lines()
        checks += 1
        output = terminal.command(
            paste_start + b"help\nconfig" + paste_end + up + down + b"\r",
            "Usage: ssh-proxy config",
        )
        assert "[E] " not in output, output
        terminal.assert_tagged_lines()
        checks += 1

        # Rustyline parses Alt+digits before custom handlers. Those malformed
        # paste events must discard the entire paste instead of repeating it
        # (ESC 9999 previously expanded "help" to tens of thousands of bytes).
        for number in (b"\x1b2", b"\x1b9999"):
            output = terminal.command(paste_start + b"help" + number + paste_end + b"\r", "")
            assert "Usage:" not in output and "[E] " not in output, output
            assert "helphelp" not in output and len(output) < 1000, output
            terminal.assert_tagged_lines()
            checks += 1
            output = terminal.command(b"help\r", "Usage: ssh-proxy")
            assert "[E] " not in output, output
            terminal.assert_tagged_lines()
            checks += 1

        # Numeric repetition of a quoted insertion is also discarded, while
        # retaining the ordinary command/draft outside that single character.
        output = terminal.command(b"help\x16\x1b9999\n\r", "Usage: ssh-proxy")
        assert "[E] " not in output and len(output) < 12000, output
        terminal.assert_tagged_lines()
        checks += 1

        output = terminal.command(b"--version\r", "[I] ssh-proxy ")
        assert "[E] " not in output, output
        terminal.assert_tagged_lines()
        checks += 1
        terminal.command(b"list\r", "[E] ")
        terminal.assert_tagged_lines()
        checks += 1

        for character in ("\u202a", "\u202e", "\u2066", "\u2069"):
            for bracketed in (False, True):
                keys = f"not{character}command".encode()
                if bracketed:
                    keys = paste_start + keys + paste_end
                output = terminal.command(keys + b"\r", "[E] unknown command")
                assert character not in terminal.text(), terminal.text()
                terminal.assert_tagged_lines()
                checks += 1
        terminal.finish(b"exit\r", 0)
        terminal.assert_tagged_lines()

    return checks


def numeric_prompt_smoke(client, defaults, home, timeout):
    checks = 0
    for no_color, colored in (("1", False), (None, True)):
        with Terminal(
            client, defaults, home, timeout, overrides={"NO_COLOR": no_color}
        ) as terminal:
            for number in (b"1", b"12", b"-1"):
                start = len(terminal.transcript)
                terminal.send(b"hel" + b"".join(b"\x1b" + bytes([digit]) for digit in number))
                terminal.expect(f"[?] {number.decode()}    ", start=start)
                assert "(arg:" not in terminal.text(start), terminal.text(start)
                assert "Usage:" not in terminal.text(start), terminal.text(start)
                terminal.assert_tagged_lines()
                # Count 1 completes the existing token, checking the preserved
                # prompt width/cursor layout. Larger/negative counts are cleared
                # with Ctrl+A/Ctrl+K before executing an ordinary command.
                terminal.send(b"p\r" if number == b"1" else b"\x01\x0bhelp\r")
                result_end = terminal.expect("Usage: ssh-proxy", start=start)
                terminal.expect(PROMPT, start=start, after=result_end)
                terminal.register_help(start, "Usage: ssh-proxy")
                terminal.assert_tagged_lines()
                sgr = set(SGR.findall(terminal.transcript))
                if colored:
                    assert b"\x1b[35m" in sgr, sgr
                    assert sgr <= {b"\x1b[36m", b"\x1b[35m", b"\x1b[0m"}, sgr
                else:
                    assert not sgr, sgr
                checks += 1
            terminal.finish(b"exit\r", 0)

    # TERM=dumb uses Rustyline's direct-input fallback, without numeric editing.
    # Forcing prompt hooks must not force SGR even in that unsupported terminal.
    with Terminal(
        client, defaults, home, timeout,
        overrides={"TERM": "dumb", "NO_COLOR": None},
    ) as terminal:
        output = terminal.command(b"help\r", "Usage: ssh-proxy")
        assert "[E] " not in output, output
        terminal.assert_tagged_lines()
        terminal.finish(b"exit\r", 0)
        assert not SGR.search(terminal.transcript), terminal.text()
        checks += 1
    return checks


def smoke(client, agent, timeout):
    checks = 0
    with tempfile.TemporaryDirectory(prefix="spx-interactive-") as temporary:
        work = pathlib.Path(temporary)
        home = work / "home"
        home.mkdir(mode=0o700)
        defaults = work / "defaults.json"
        private_json(defaults, {"log_level": "info", "web_port": 8821})
        quoted_directory = work / "config space"
        quoted_directory.mkdir(mode=0o700)
        alternate = quoted_directory / "alternate config.json"
        private_json(alternate, {"log_level": "warn", "web_port": 9032})
        original_files = {path for path in work.rglob("*") if path.is_file()}

        help_checks = plain_help_smoke(client, agent, home, timeout)
        checks += help_checks

        with Terminal(client, defaults, home, timeout) as terminal:
            for keys, usage in [
                (b"pub\t --help\r", "Usage: ssh-proxy publish"),
                (b"agent ch\t --help\r", "Usage: ssh-proxy agent check"),
            ]:
                output = terminal.command(keys, usage)
                assert "[E] " not in output, output
                checks += 1

            output = terminal.command(
                b"config sh\t --log-l\t d\t --json\r", '"log_level": "debug"'
            )
            settings = configuration(output)
            assert settings["log_level"] == "debug", settings
            assert settings["web_port"] == 8821, settings
            checks += 1

            output = terminal.command(b"not-a-command\r", "[E] unknown command")
            assert "not-a-command" in output, output
            checks += 1

            output = terminal.command(b"config sh\t --json\r", '"web_port": 8821')
            settings = configuration(output)
            assert settings["log_level"] == "info", settings
            checks += 1

            # Put the cursor after "pub" within a malformed token. Completing
            # must replace its entire suffix, leaving the following --help intact.
            output = terminal.command(
                b"publisX --help\x01\x06\x06\x06\t\r", "Usage: ssh-proxy publish"
            )
            assert "[E] " not in output, output
            checks += 1

            output = terminal.command(
                f'config show --config "{quoted_directory}/al\t --json\r',
                '"web_port": 9032',
            )
            settings = configuration(output)
            assert settings["log_level"] == "warn", settings
            assert settings["web_port"] == 9032, settings
            checks += 1

            # Exercise tunnel option completion without opening an SSH connection.
            for keys in (
                b"list --json\r",
                b"publish --loc\t 8080 --proxy-p\t 9000 --json\r",
                b"connect --loc\t [::1]:18080 --proxy-p\t 9000 --json\r",
            ):
                output = terminal.command(keys, "MISSING_RELAY")
                assert configuration(output)["type"] == "error", output
                checks += 1

            # Circular completion selects debug, then error, in sorted order.
            output = terminal.command(
                b"config show --log-level \t\t --json\r", '"log_level": "error"'
            )
            assert configuration(output)["log_level"] == "error", output
            checks += 1

            output = terminal.command(b"he\t\r", "Usage: ssh-proxy")
            assert "[E] " not in output, output
            checks += 1
            terminal.finish(b"ex\t\r", 0)

        history_checks = history_smoke(client, defaults, home, timeout)
        checks += history_checks
        single_line_checks = single_line_smoke(client, defaults, home, timeout)
        checks += single_line_checks
        numeric_checks = numeric_prompt_smoke(client, defaults, home, timeout)
        checks += numeric_checks

        with Terminal(client, defaults, home, timeout) as terminal:
            terminal.finish(b"\x03", 130)

        with Terminal(client, defaults, home, timeout) as terminal:
            terminal.finish(b"\x04", 0)

        # Existing command validation may create the normal file log, but never a history file.
        created_files = {path for path in work.rglob("*") if path.is_file()} - original_files
        assert created_files <= {work / "ssh-proxy.log"}, f"Unexpected persisted files: {created_files}"
        assert json.loads(defaults.read_text()) == {"log_level": "info", "web_port": 8821}

    print(
        f"Interactive completion/history smoke passed: {checks} command checks "
        f"({help_checks} plain-help/version/error checks, {history_checks} history checks, "
        f"{single_line_checks} single-line/tag checks, "
        f"{numeric_checks} numeric-prompt/color checks); "
        "no history files; "
        "exit, Ctrl+C and EOF restored terminal modes."
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=pathlib.Path, help="native Unix ssh-proxy executable")
    parser.add_argument(
        "--agent", type=pathlib.Path,
        help="native relay agent; defaults to ssh-proxy-agent beside the client when present",
    )
    parser.add_argument("--timeout", type=float, default=15, help="timeout per action in seconds")
    arguments = parser.parse_args()
    if arguments.timeout <= 0:
        parser.error("--timeout must be positive")
    client = arguments.client.resolve(strict=True)
    agent = arguments.agent
    if agent is None and client.with_name("ssh-proxy-agent").is_file():
        agent = client.with_name("ssh-proxy-agent")
    smoke(client, agent.resolve(strict=True) if agent else None, arguments.timeout)
