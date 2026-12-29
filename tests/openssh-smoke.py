#!/usr/bin/env python3
"""Exercise the native CLI against an isolated loopback OpenSSH server."""

import argparse
import errno
import hashlib
import json
import os
import pathlib
import pty
import pwd
import re
import select
import shlex
import shutil
import signal
import socket
import subprocess
import tempfile
import time

from openssh_harness import (
    CommandRecorder,
    TcpGate,
    available_port,
    benchmark,
    forwarded_pairs,
    generate_ed25519_pair,
    port_released,
    relay_bridges,
    sshd_executable,
    stop_processes,
    wait_for_sshd,
    wait_until,
    write_sshd_config,
)


LOG_TAGS = ("[I]", "[D]", "[W]", "[E]")
TERMINAL_TAGS = ("[I]", "[+]", "[D]", "[W]", "[E]", "[?]")


def tagged_human_line(tag, message=""):
    return f"{tag} {message}"


def assert_tagged_human_output(text):
    assert "\x1b" not in text, text
    # Only the final newline is structural; blank lines cannot hide bad blocks.
    lines = text.split("\n")
    if lines[-1] == "":
        lines.pop()
    have_head = False
    for line in lines:
        assert line.strip(), text
        if line.startswith(tuple(tag + " " for tag in TERMINAL_TAGS)):
            have_head = True
        else:
            assert have_head and line.startswith("    "), text


def assert_kv(text, label, value=None, indent=4):
    """Style B rows have no colon, a two-space gutter and an aligned value."""
    pattern = rf"^{' ' * indent}{re.escape(label)} {{2,}}(.+)$"
    values = [match.group(1) for line in text.splitlines() if (match := re.match(pattern, line))]
    assert values, f"Missing KV {label!r}:\n{text}"
    if value is not None:
        assert str(value) in values, f"KV {label!r} lacks {value!r}:\n{text}"


def assert_aligned_kvs(text, labels, indent=4):
    columns = []
    for label in labels:
        pattern = rf"^{' ' * indent}{re.escape(label)} {{2,}}(\S.*)$"
        matches = [re.match(pattern, line) for line in text.splitlines()]
        matches = [match for match in matches if match]
        assert matches, f"Missing aligned KV {label!r}:\n{text}"
        columns.extend(match.start(1) for match in matches)
    assert len(set(columns)) == 1, f"Unaligned KVs {labels!r}:\n{text}"


def check_ready_blocks(log_path, command, english=False, count=1):
    remote_port = command[command.index("--proxy-port") + 1]
    local = command[command.index("--local") + 1]
    if local.isdecimal():
        local = f"127.0.0.1:{local}"
    if command[0] == "publish":
        title = "[+] Publication ready" if english else "[+] 发布已就绪"
        route = (
            f"    Route  Relay 127.0.0.1:{remote_port} → Target {local}"
            if english
            else f"    路由  中继 127.0.0.1:{remote_port} → 目标 {local}"
        )
    else:
        title = "[+] Connection ready" if english else "[+] 访问已就绪"
        route = (
            f"    Route  Local {local} → Proxy port {remote_port}"
            if english
            else f"    路由  本机 {local} → 代理端口 {remote_port}"
        )
    # File logs and terminal output are written independently.
    wait_until(lambda: log_path.read_text().count(" → ") >= count, "CLI ready route")
    output = log_path.read_text()
    assert_tagged_human_output(output)
    lines = output.splitlines()
    positions = [i for i, line in enumerate(lines) if line == title]
    assert len(positions) == count, output
    for i in positions:
        assert lines[i + 1:i + 2] == [route], output
        assert i + 2 == len(lines) or not lines[i + 2].startswith("    "), output
    return output


class SmokeHarness:
    def __init__(self, cli, agent, work, evidence, embedded):
        self.cli = cli
        self.agent = agent
        self.work = work
        self.evidence = evidence
        self.embedded = embedded
        self.commands = CommandRecorder(evidence)
        self.metrics = {"mode": "agent"}
        self.ssh_port = available_port()
        self.relay_port = available_port()
        self.access_port = available_port()
        self.account = pwd.getpwuid(os.getuid()).pw_name
        self.sshd = sshd_executable()
        self.relay_home = work / "relay-home-parent/home"
        self.known_hosts = work / "known_hosts"
        self.configuration = work / "sshd_config"
        self.client_log = work / "ssh-proxy.log"
        self.tasks = []
        self.common = [
            str(cli),
            "--identity", str(work / "identity"),
            "--known-hosts", str(self.known_hosts),
            "--config", str(work / "config.json"),
            "--retry-delay", "1",
            "--log-level", "debug",
        ]
        self.arguments = self.common + ["--relay", f"{self.account}@127.0.0.1:{self.ssh_port}"]
        self.agent_arguments = ["--relay-agent-path", str(agent)]
        self.english_environment = {**os.environ, "SSH_PROXY_LANG": "en"}

    def prepare_sshd(self):
        for name in ("host", "identity"):
            generate_ed25519_pair(self.work / name, runner=self.commands.run)
        public = (self.work / "host.pub").read_text().split()[:2]
        self.public_key = public
        self.known_hosts.write_text(f"[127.0.0.1]:{self.ssh_port} {' '.join(public)}\n")
        relay_options = [
            "Subsystem sftp internal-sftp",
            f"SetEnv XDG_STATE_HOME={self.work / 'state'}",
        ]
        if self.embedded:
            self.relay_home.mkdir(parents=True)
            relay_options[1] += f" HOME={self.relay_home}"
            relay_options.append("MaxSessions 1")
        write_sshd_config(
            self.configuration,
            port=self.ssh_port,
            host_key=self.work / "host",
            authorized_keys=self.work / "identity.pub",
            pid_file=self.work / "sshd.pid",
            account=self.account,
            extra_options=relay_options,
        )

    def invoke(self, *command, agent_path=None, use_default_agent=True, timeout=25, raw_json=False):
        if agent_path is None and use_default_agent:
            agent_path = self.agent
        agent_option = [] if agent_path is None else ["--relay-agent-path", str(agent_path)]
        result = self.commands.run(
            self.arguments + [*agent_option, *command, "--json"],
            capture_output=True, text=True, timeout=timeout,
        )
        if result.returncode:
            raise RuntimeError(f"{command} failed ({result.returncode})\n{result.stdout}{result.stderr}")
        assert not result.stderr, result.stderr
        if raw_json:
            return json.loads(result.stdout)
        lines = [line for line in result.stdout.splitlines() if line.strip()]
        assert lines, f"no JSON output for {command}"
        last = json.loads(lines[-1])
        assert last["type"] == "result", last
        return last["result"]

    def invoke_human(self, *command, verbose=False, agent_path=None):
        agent_option = self.agent_arguments if agent_path is None else ["--relay-agent-path", str(agent_path)]
        result = self.commands.run(
            self.arguments + agent_option + [*command, *(["--verbose"] if verbose else [])],
            capture_output=True, text=True, timeout=25, env=self.english_environment,
        )
        assert result.returncode == 0, result.stdout + result.stderr
        context = {"list": "Listing sessions", "agent": "Checking relay agent", "speed": "Running speed test", "kill": "Stopping sessions"}[command[0]]
        heading = tagged_human_line("[I]", context)
        assert heading in result.stderr.splitlines(), result.stderr
        assert_kv(result.stderr, "Relay", f"{self.account}@127.0.0.1:{self.ssh_port}")
        assert context not in result.stdout, result.stdout
        assert "Task stopped" not in result.stdout + result.stderr, result.stdout + result.stderr
        assert not any("\u4e00" <= char <= "\u9fff" for char in result.stdout + result.stderr)
        assert_tagged_human_output(result.stdout)
        assert_tagged_human_output(result.stderr)
        if verbose:
            for detail in ("Config file", "Log file", "Authentication", "Agent path", "cli-"):
                assert detail in result.stderr, result.stderr
            assert result.stderr.count("[D] Runtime parameters\n") == 1, result.stderr
            assert_kv(result.stderr, "Identity file", self.work / "identity")
            assert str(self.known_hosts) in result.stderr, result.stderr
        else:
            assert "[D] " not in result.stderr, result.stderr
            if command[0] in ("list", "agent"):
                assert len(result.stderr.splitlines()) == 2, result.stderr
        return result.stdout

    def log_count(self, process, message):
        if not self.client_log.exists():
            return 0
        return sum(
            f"pid={process.pid} " in line and message in line
            for line in self.client_log.read_text().splitlines()
        )

    def state_count(self, process, state):
        return self.log_count(process, f"[{state}]")

    def start(self, *command, via_gate=False, wait_ready=True, managed=False, english=False):
        log_path = self.work / f"{command[0]}-{len(self.tasks)}.log"
        stdout_path = log_path.with_suffix(".stdout")
        task_arguments = self.arguments
        if via_gate:
            task_arguments = self.common + ["--relay", f"{self.account}@127.0.0.1:{self.gate.port}"]
        with log_path.open("w") as log, stdout_path.open("w") as stdout:
            process = self.commands.popen(
                task_arguments + [*([] if managed else self.agent_arguments), *command],
                stdout=stdout, stderr=log,
                env={**os.environ, "SSH_PROXY_LANG": "en" if english else "zh"},
            )
        process.stderr_path = log_path
        self.tasks.append(process)
        if not wait_ready:
            return process

        def ready():
            output = log_path.read_text()
            if process.poll() is not None:
                raise RuntimeError(f"{command[0]} exited early\n{output}")
            assert not stdout_path.read_bytes(), "task status leaked onto stdout"
            return self.state_count(process, "Ready")

        wait_until(ready, command[0] + " READY")
        check_ready_blocks(log_path, command, english)
        assert not stdout_path.read_bytes(), "task status leaked onto stdout"
        process.mark_phase("ready")
        return process

    @staticmethod
    def assert_english_stop(process, reason):
        output = process.stderr_path.read_text()
        assert output.splitlines().count(tagged_human_line("[I]", reason)) == 1, output
        assert "Ctrl+C" not in output, output
        assert not any("\u4e00" <= char <= "\u9fff" for char in output), output

    def transfer(self):
        payload = os.urandom(311_296)
        with forwarded_pairs(self.echo, [self.access_port]) as (clients, targets):
            for source, sink in [(clients[0], targets[0]), (targets[0], clients[0])]:
                source.sendall(payload)
                source.shutdown(socket.SHUT_WR)
                received = bytearray()
                while packet := sink.recv(32_768):
                    received.extend(packet)
                assert received == payload, "forwarded bytes or half-close differed"
        return len(payload)


def verify_cli_validation(harness):
    # Legacy `create` subcommand and removed flags must fail with exit code 2.
    rejected = harness.commands.run([str(harness.cli), "create"], capture_output=True, text=True)
    assert rejected.returncode == 2, rejected.stdout + rejected.stderr
    assert rejected.stderr.startswith(tagged_human_line("[E]")), rejected.stderr
    for flag, value in (("--ssh-port", "22"), ("--ssh-user", "user"), ("--agent-path", "./agent")):
        rejected = harness.commands.run([str(harness.cli), "list", flag, value], capture_output=True, text=True)
        assert rejected.returncode == 2 and flag in rejected.stderr, rejected.stderr
        assert rejected.stderr.startswith(tagged_human_line("[E]")), rejected.stderr
    assert_tagged_human_output(rejected.stderr)
    assert "--help" not in rejected.stderr and "Hint" not in rejected.stderr, rejected.stderr
    assert isinstance(harness.invoke("config", "show", use_default_agent=False, raw_json=True), dict)


def verify_host_key_prompt_lines(harness):
    """Visible input must end its prompt on stderr, not just on stdin's TTY."""
    prompt = tagged_human_line("[?]", "Trust and save this host key? Type yes to confirm: ")

    def decline_host_key(shared_terminal):
        known_hosts = harness.work / f"untrusted-hosts-{shared_terminal}"
        arguments = harness.arguments.copy()
        arguments[arguments.index("--known-hosts") + 1] = str(known_hosts)
        terminal, stdin = pty.openpty()
        process = None
        readers = {}
        captured = {"terminal": bytearray(), "stderr": bytearray()}
        try:
            process = harness.commands.popen(
                arguments + harness.agent_arguments + ["--retry", "off", "list"],
                stdin=stdin, stdout=stdin,
                stderr=stdin if shared_terminal else subprocess.PIPE,
                env={**harness.english_environment, "NO_COLOR": "1"},
            )
            harness.tasks.append(process)
            os.close(stdin)
            stdin = None
            readers[terminal] = "terminal"
            if not shared_terminal:
                readers[process.stderr.fileno()] = "stderr"
            for descriptor in readers:
                os.set_blocking(descriptor, False)
            deadline = time.monotonic() + 15
            answered = False
            while readers or process.poll() is None:
                remaining = deadline - time.monotonic()
                assert remaining > 0, f"host-key prompt timed out: {captured!r}"
                if not readers:
                    time.sleep(min(remaining, 0.01))
                    continue
                ready, _, _ = select.select(list(readers), [], [], min(remaining, 0.1))
                for descriptor in ready:
                    try:
                        chunk = os.read(descriptor, 65_536)
                    except BlockingIOError:
                        continue
                    except OSError as error:
                        if error.errno != errno.EIO:
                            raise
                        chunk = b""
                    if chunk:
                        captured[readers[descriptor]].extend(chunk)
                    else:
                        del readers[descriptor]
                output = captured["terminal" if shared_terminal else "stderr"]
                if not answered and prompt.encode() in output:
                    process.mark_phase("host_key_prompt")
                    os.write(terminal, b"no\n")
                    answered = True
            assert process.wait(timeout=5) == 1, captured
            assert answered, captured
            output = captured["terminal" if shared_terminal else "stderr"].decode().replace("\r\n", "\n")
            assert_tagged_human_output(output)
            lines = output.splitlines()
            expected_prompt = prompt + ("no" if shared_terminal else "")
            assert lines.count(expected_prompt) == 1, output
            prompt_index = lines.index(expected_prompt)
            assert lines[prompt_index + 1].startswith("[E] "), output
            assert "Operation cancelled" in lines[prompt_index + 1], output
            assert not known_hosts.exists() or not known_hosts.read_text(), known_hosts
            if not shared_terminal:
                # This is the OS's echo on stdin/stdout, not program output.
                assert captured["terminal"].replace(b"\r\n", b"\n") == b"no\n", captured
        finally:
            if process is not None:
                if process.poll() is None:
                    process.kill()
                process.wait(timeout=5)
                if process.stderr is not None:
                    process.stderr.close()
            if stdin is not None:
                os.close(stdin)
            os.close(terminal)

    decline_host_key(False)
    decline_host_key(True)
    print(
        "PASS host-key confirmation keeps redirected stderr prompts/errors on separate tagged lines "
        "without an extra blank line on a shared PTY",
        flush=True,
    )


def verify_embedded_install(harness):
    destination = harness.relay_home / ".ssh-proxy/bin/ssh-proxy-agent"
    original = harness.agent.read_bytes()
    rejected = harness.commands.run(
        harness.arguments + ["--retry", "off", *harness.connect_base],
        capture_output=True, text=True, timeout=15,
    )
    assert rejected.returncode and "AGENT_MISSING" in rejected.stderr, rejected.stderr
    assert not destination.exists()

    # Even a matching digest must not execute a managed path another user can change.
    destination.parent.mkdir(parents=True, mode=0o700)
    destination.parent.parent.chmod(0o700)
    marker = harness.work / "unsafe-agent-executed"
    destination.write_text(
        f"#!/bin/sh\ntouch {shlex.quote(str(marker))}\n"
        f"exec {shlex.quote(str(harness.agent))} \"$@\"\n"
    )
    destination.chmod(0o700)
    for unsafe in (
        harness.relay_home.parent,
        harness.relay_home,
        destination.parent.parent,
        destination.parent,
        destination,
    ):
        unsafe.chmod(0o770)
        try:
            for command in (["agent", "check", "--json"], harness.publish_base):
                result = harness.commands.run(
                    harness.arguments + ["--retry", "off", *command],
                    capture_output=True, text=True, timeout=15,
                )
                assert not marker.exists(), "executed an unsafe managed agent before checking its path"
                combined = result.stdout + result.stderr
                assert result.returncode and "AGENT_PATH_TYPE" in combined, combined
        finally:
            unsafe.chmod(0o700)
    destination.unlink()
    destination.symlink_to(harness.agent)
    result = harness.commands.run(
        harness.arguments + ["agent", "check", "--json"],
        capture_output=True, text=True, timeout=15,
    )
    combined = result.stdout + result.stderr
    assert result.returncode and "AGENT_PATH_TYPE" in combined, combined
    destination.unlink()
    print("PASS managed digest checks reject writable HOME/ancestors, directories, files and symlinks", flush=True)

    def answer_install(answer):
        log_path = harness.work / f"install-{answer}.log"
        terminal, stdin = pty.openpty()
        try:
            with log_path.open("w") as log:
                process = harness.commands.popen(
                    harness.arguments + ["--retry", "off", *harness.publish_base],
                    stdin=stdin, stdout=log, stderr=subprocess.STDOUT,
                )
            harness.tasks.append(process)
            wait_until(
                lambda: any(prompt in log_path.read_text() for prompt in (
                    "安装内置代理", "Install the embedded agent",
                )),
                "install confirmation",
            )
            process.mark_phase("install_prompt")
            os.write(terminal, f"{answer}\n".encode())
            if answer == "yes":
                wait_until(lambda: harness.state_count(process, "Ready"), "publication with embedded agent")
                process.mark_phase("ready")
            else:
                process.begin_stop("installation declined")
                assert process.wait(timeout=10) == 1, log_path.read_text()
                assert "AGENT_INSTALL_DECLINED" in log_path.read_text()
        finally:
            os.close(stdin)
            os.close(terminal)
        return process

    answer_install("no")
    assert not destination.exists()
    publisher = answer_install("yes")
    assert destination.read_bytes() == original and os.access(destination, os.X_OK)
    accessor = harness.start(*harness.connect_base, managed=True)
    harness.transfer()
    assert harness.invoke("agent", "check", use_default_agent=False)["path"] == str(destination)

    def extra_publication():
        return harness.start(
            "publish", "--local", str(harness.target_port),
            "--proxy-port", str(available_port()), managed=True,
        )

    before = destination.stat()
    matching = extra_publication()
    after = destination.stat()
    assert (before.st_ino, before.st_mtime_ns) == (after.st_ino, after.st_mtime_ns)
    corrupted = destination.with_name("corrupted-agent")
    corrupted.write_bytes(bytes([original[0] ^ 1]) + original[1:])
    corrupted.replace(destination)
    replacement = extra_publication()
    assert destination.read_bytes() == original
    assert not list(destination.parent.glob("*.part-*"))
    harness.transfer()
    for process in (accessor, publisher, matching, replacement):
        process.terminate()
        assert process.wait(timeout=5) == 143
    wait_until(lambda: port_released(harness.relay_port), "managed publication port release")
    destination.unlink()
    unattended = harness.start(*harness.publish_base, "--install-agent", managed=True)
    assert destination.read_bytes() == original
    unattended.terminate()
    assert unattended.wait(timeout=5) == 143
    wait_until(lambda: port_released(harness.relay_port), "unattended publication port release")
    destination.unlink()
    assert harness.invoke("agent", "install", use_default_agent=False)["installed"]
    assert destination.read_bytes() == original
    print(
        "PASS embedded first-install confirmation, read-only connect, matching SHA-256, "
        "atomic replacement with an active publication, and unattended install",
        flush=True,
    )


def verify_agent_install_and_check(harness):
    assert harness.invoke("agent", "check")
    legacy = harness.work / "legacy-agent"
    legacy.write_text(
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n"
        "  printf '%s\\n' 'ssh-proxy-agent 0.9.0'\nelse\n  exit 1\nfi\n"
    )
    legacy.chmod(0o700)
    status = harness.invoke("agent", "check", agent_path=legacy)
    assert status["installed"] and status["version"] == "0.9.0", status
    assert status["sha256"] is None and status["up_to_date"] is None, status
    print("PASS agent check", flush=True)

    agent_digest = hashlib.sha256(harness.agent.read_bytes()).hexdigest()
    for verbose in (False, True):
        output = harness.invoke_human("agent", "check", verbose=verbose)
        assert output.startswith(tagged_human_line("[+]", "Relay agent installed\n")), output
        assert_kv(output, "Path", harness.agent)
        assert_kv(output, "Version")
        assert_aligned_kvs(output, ["Path", "Version", *(["Management", "SHA-256"] if verbose else [])])
        if verbose:
            assert_kv(output, "Management", "Manual")
            assert_kv(output, "SHA-256", agent_digest)
        else:
            assert "Management" not in output and "SHA-256" not in output, output
    print("PASS normal/verbose agent text and stdout/stderr separation", flush=True)

    missing = harness.work / "missing-agent"
    output = harness.invoke_human("agent", "check", agent_path=missing)
    assert output.startswith(tagged_human_line("[W]", "Relay agent not installed\n")), output
    assert_kv(output, "Path", missing)
    assert_kv(output, "Guide", "Use agent install, or --relay-agent-path for an existing agent")
    assert_aligned_kvs(output, ["Path", "Guide"])
    assert "Hint" not in output, output
    print("PASS missing-agent check uses W without changing the successful check exit code", flush=True)

    installed = harness.work / "ssh-proxy-agent-installed"
    harness.invoke("agent", "install", str(harness.agent), agent_path=installed)
    assert installed.read_bytes() == harness.agent.read_bytes()
    assert os.access(installed, os.X_OK)
    assert harness.invoke("agent", "check", agent_path=installed)
    print("PASS SFTP install and executable handshake", flush=True)

    invalid_agent = harness.work / "invalid-agent"
    invalid_agent.write_bytes(b"invalid relay executable\n")
    rejected = harness.commands.run(
        harness.arguments + ["--relay-agent-path", str(installed), "agent", "install", str(invalid_agent)],
        capture_output=True, text=True, timeout=25,
    )
    assert rejected.returncode != 0, rejected.stdout
    assert installed.read_bytes() == harness.agent.read_bytes(), "failed install replaced the working agent"
    assert "AGENT_ASSET_START" in rejected.stderr, rejected.stderr
    assert any(
        line.startswith(tagged_human_line("[E]")) and "AGENT_ASSET_START" in line
        for line in rejected.stderr.splitlines()
    ), rejected.stderr
    assert_tagged_human_output(rejected.stderr)
    assert rejected.stderr.splitlines()[next(i for i, line in enumerate(rejected.stderr.splitlines()) if line.startswith("[E] "))].endswith("[AGENT_ASSET_START]"), rejected.stderr
    assert "Hint" not in rejected.stderr, rejected.stderr
    assert not list(harness.work.glob("ssh-proxy-agent-installed.part-*"))
    assert harness.invoke("agent", "check", agent_path=installed)["installed"]
    print("PASS failed executable validation preserves the installed agent and removes staged upload", flush=True)

    upload_asset = harness.work / "large-agent-upload"
    with upload_asset.open("wb") as binary:
        binary.truncate(128 * 1024 * 1024)
    upload_destination = harness.work / "cancelled-agent"
    with (harness.work / "cancelled-upload.log").open("w") as log:
        upload = harness.commands.popen(
            harness.arguments + [
                "--relay-agent-path", str(upload_destination),
                "agent", "install", str(upload_asset),
            ],
            stdout=log, stderr=subprocess.STDOUT,
        )
    harness.tasks.append(upload)
    wait_until(
        lambda: any(path.stat().st_size > 0 for path in harness.work.glob("cancelled-agent.part-*")),
        "SFTP partial upload",
    )
    upload.mark_phase("upload_started")
    cancelled_at = time.monotonic()
    upload.send_signal(signal.SIGTERM)
    assert upload.wait(timeout=5) == 143
    assert time.monotonic() - cancelled_at < 3
    assert not list(harness.work.glob("cancelled-agent.part-*")), "cancelled SFTP upload left a partial file"
    assert not upload_destination.exists()
    upload_asset.unlink()
    print("PASS SFTP cancellation removes partial upload within 3 seconds (143)", flush=True)


def verify_tunnel_and_transfer(harness, server):
    # Verify JSON Lines streaming output on publish/connect
    json_log = harness.work / "json-publish.stdout"
    with json_log.open("w") as stdout, (harness.work / "json-publish.stderr").open("w") as stderr:
        json_pub = harness.commands.popen(
            harness.arguments + harness.agent_arguments + [
                "--json", "publish",
                "--local", str(harness.target_port),
                "--proxy-port", str(available_port()),
            ],
            stdout=stdout, stderr=stderr,
        )
    harness.tasks.append(json_pub)
    wait_until(
        lambda: any(
            json.loads(line).get("state") == "READY"
            for line in json_log.read_text().splitlines() if line.strip()
        ),
        "JSON Lines READY event",
    )
    json_pub.mark_phase("ready")
    json_pub.terminate()
    assert json_pub.wait(timeout=5) == 143
    print("PASS global --json emits JSON Lines for publish", flush=True)

    started = time.monotonic()
    publisher = harness.start(*harness.publish_base, "--device", "Smoke test")
    harness.metrics["publish_ready_ms"] = (time.monotonic() - started) * 1000
    started = time.monotonic()
    accessor = harness.start(*harness.connect_base)
    harness.metrics["connect_ready_ms"] = (time.monotonic() - started) * 1000
    transferred = harness.transfer()
    sessions = harness.invoke("list")
    pubs = [record for record in sessions if record["role"] == "publish"]
    conns = [record for record in sessions if record["role"] == "connect"]
    assert len(pubs) == 1 and pubs[0]["relay_port"] == harness.relay_port
    assert pubs[0]["device"] == "Smoke test"
    assert len(conns) == 1 and conns[0]["relay_port"] == harness.relay_port
    print(f"PASS publish, connect, half-close and list ({transferred} bytes)", flush=True)

    for verbose in (False, True):
        output = harness.invoke_human("list", verbose=verbose)
        assert output.startswith(tagged_human_line("[+]", "2 sessions (publish 1 / connect 1)\n")), output
        assert "    Publish  Proxy port " in output, output
        assert "    Connect  Proxy port " in output, output
        assert sum(line.startswith("[+] ") for line in output.splitlines()) == 1, output
        for record in sessions:
            assert output.count(record["session_id"]) == 1, output
            if verbose:
                assert_kv(output, "Instance", record["instance_id"], indent=8)
        if verbose:
            assert sum(bool(re.match(r"^        Started {2,}", line)) for line in output.splitlines()) == 2, output
        else:
            assert "Started" not in output and "Instance" not in output, output
    print("PASS normal/verbose list text and full session IDs", flush=True)

    if harness.evidence:
        harness.metrics.update(benchmark(harness.echo, harness.access_port, publisher, accessor, server))
        print(f"PASS published data benchmark {harness.metrics}", flush=True)

    harness.metrics["relay_bridges"] = {}
    for count in [1, 8, 32, 128]:
        with forwarded_pairs(harness.echo, [harness.access_port] * count):
            wait_until(lambda: relay_bridges(harness.relay_port) == count, f"{count} active bridges")
            harness.metrics["relay_bridges"][str(count)] = relay_bridges(harness.relay_port)
        wait_until(lambda: relay_bridges(harness.relay_port) == 0, "idle bridge count")
    print(f"PASS active relay data bridges {harness.metrics['relay_bridges']}", flush=True)

    second_port = available_port()
    second = harness.start(
        "connect", "--local", f"127.0.0.1:{second_port}",
        "--proxy-port", str(harness.relay_port),
    )
    with forwarded_pairs(harness.echo, [harness.access_port, second_port]):
        assert relay_bridges(harness.relay_port) == 2
    second.terminate()
    assert second.wait(timeout=3) == 143
    harness.transfer()
    print("PASS independently authenticated access tasks and idle reuse", flush=True)
    return publisher, accessor


def verify_kill_and_speed(harness, publisher, accessor):
    temp_port = available_port()
    temp_pub = harness.start(
        "publish", "--local", f"localhost:{harness.target_port}",
        "--proxy-port", str(temp_port), english=True,
    )
    assert any(r["relay_port"] == temp_port for r in harness.invoke("list"))
    temp_pub.begin_stop("kill --proxy-port")
    assert harness.invoke("kill", "--proxy-port", str(temp_port))["stopped"] == 1
    assert temp_pub.wait(timeout=8) == 0
    harness.assert_english_stop(temp_pub, "Stopped by relay account")
    wait_until(lambda: port_released(temp_port), "targeted relay_port stop release")
    harness.transfer()
    print("PASS targeted kill --proxy-port leaves other sessions running", flush=True)

    session_port = available_port()
    session_access = harness.start(
        "connect", "--local", str(session_port),
        "--proxy-port", str(harness.relay_port), english=True,
    )
    with forwarded_pairs(harness.echo, [harness.access_port, session_port]):
        pass
    session_records = [
        record for record in harness.invoke("list")
        if record["role"] == "connect" and record["port"] == session_port
    ]
    assert len(session_records) == 1, session_records
    session_id = session_records[0]["session_id"]
    session_access.begin_stop("kill --session")
    assert harness.invoke("kill", "--session", session_id)["stopped"] == 1
    assert session_access.wait(timeout=8) == 0
    harness.assert_english_stop(session_access, "Stopped by relay account")
    wait_until(lambda: port_released(session_port), "targeted session stop release")
    assert all(record["session_id"] != session_id for record in harness.invoke("list"))
    harness.transfer()
    print("PASS targeted kill --session leaves other sessions running", flush=True)

    for options in ((), ("--proxy-port", str(harness.relay_port))):
        speed = harness.invoke("speed", *options)
        assert speed["upload_mbps"] > 0 and speed["download_mbps"] > 0
        assert speed["rtt_ms"] > 0 and speed["jitter_ms"] >= 0
        output = harness.invoke_human("speed", *options, verbose=bool(options))
        assert output.startswith("[+] Speed test complete\n"), output
        labels = ["Upload", "Download", "RTT", "Jitter"]
        if options:
            labels += ["Upload data", "Download data"]
            assert re.search(r"^    Upload data {2,}\d+ bytes in [0-9.]+ ms$", output, re.MULTILINE), output
        else:
            assert "Upload data" not in output and "Download data" not in output, output
        assert_aligned_kvs(output, labels)
        print(f"PASS {'published endpoint' if options else 'direct relay'} speed JSON and aligned Success block {speed}", flush=True)

    publisher.begin_stop("kill --all")
    accessor.begin_stop("kill --all")
    assert harness.invoke("kill", "--all")["stopped"]
    assert publisher.wait(timeout=8) == accessor.wait(timeout=8) == 0
    assert harness.invoke("list") == []
    for verbose in (False, True):
        output = harness.invoke_human("list", verbose=verbose)
        assert output == "[+] No active sessions\n", output
        output = harness.invoke_human("kill", "--all", verbose=verbose)
        assert output.startswith("[+] No matching active sessions\n"), output
        if verbose:
            assert_kv(output, "Generation")
        else:
            assert output == "[+] No matching active sessions\n", output
    print("PASS account stop, listener release, empty list and normal/verbose kill blocks", flush=True)


def verify_offline_recovery(harness):
    stopped = harness.start(*harness.publish_base, english=True)
    stopped.send_signal(signal.SIGTERM)
    assert stopped.wait(timeout=5) == 143
    harness.assert_english_stop(stopped, "Task stopped")
    print("PASS subsequent publish and local SIGTERM (143)", flush=True)

    offline_publisher = harness.start(*harness.publish_base, via_gate=True)
    idle = harness.start(*harness.connect_base)
    harness.transfer()
    harness.gate.set_online(False)
    wait_until(lambda: harness.state_count(offline_publisher, "Backoff"), "publisher backoff")
    started = time.monotonic()
    harness.gate.set_online(True)
    wait_until(lambda: harness.state_count(offline_publisher, "Ready") >= 2, "publisher recovery")
    output = check_ready_blocks(offline_publisher.stderr_path, harness.publish_base, count=2)
    assert any(line.startswith(tagged_human_line("[W]")) for line in output.splitlines()), output
    harness.transfer()
    harness.metrics["idle_recovery_ms"] = (time.monotonic() - started) * 1000
    print(f"PASS idle recovery and transfer in {harness.metrics['idle_recovery_ms']:.2f} ms", flush=True)

    idle.terminate()
    assert idle.wait(timeout=3) == 143
    offline_accessor = harness.start(*harness.connect_base, via_gate=True)
    backoffs = {task: harness.state_count(task, "Backoff") for task in (offline_publisher, offline_accessor)}
    harness.gate.set_online(False)
    wait_until(
        lambda: all(harness.state_count(task, "Backoff") > previous for task, previous in backoffs.items()),
        "disconnected publisher and accessor backoff",
    )
    assert not port_released(harness.access_port), "connect released its local port during agent reconnect"
    offline_publisher.begin_stop("kill --all while offline, then reconnect")
    offline_accessor.begin_stop("kill --all while offline, then reconnect")
    offline_kill = harness.invoke("kill", "--all")
    assert offline_kill["generation"] > 0, offline_kill
    harness.gate.set_online(True)
    assert offline_publisher.wait(timeout=15) == offline_accessor.wait(timeout=15) == 0
    assert harness.invoke("list") == []
    assert port_released(harness.relay_port)
    print("PASS account stop remains effective after offline sessions reconnect (0)", flush=True)


def verify_service_interrupts(harness):
    def interrupt(process, *, ever_ready):
        process.send_signal(signal.SIGINT)
        assert process.wait(timeout=5) == (0 if ever_ready else 130), process.stderr_path.read_text()
        reason, other = ("Task stopped", "Task cancelled") if ever_ready else ("Task cancelled", "Task stopped")
        harness.assert_english_stop(process, reason)
        assert other not in process.stderr_path.read_text()
        assert harness.log_count(process, reason) == 1
        assert harness.log_count(process, other) == 0

    publisher = harness.start(*harness.publish_base, english=True)
    accessor = harness.start(*harness.connect_base, via_gate=True, english=True)
    previous = harness.state_count(accessor, "Backoff")
    harness.gate.set_online(False)
    # Let a full reconnect attempt fail so only the earlier attempt reached Ready.
    wait_until(lambda: harness.state_count(accessor, "Backoff") >= previous + 2, "accessor failed reconnect")
    interrupt(accessor, ever_ready=True)

    pending = harness.start(*harness.connect_base, via_gate=True, wait_ready=False, english=True)
    wait_until(lambda: harness.state_count(pending, "Backoff"), "accessor first connection backoff")
    assert harness.state_count(pending, "Ready") == 0
    interrupt(pending, ever_ready=False)
    harness.gate.set_online(True)
    interrupt(publisher, ever_ready=True)
    print("PASS SIGINT cancels before Ready (130) and stops after Ready, including during reconnect (0)", flush=True)


def verify_file_log_tags(harness):
    lines = harness.client_log.read_text().splitlines()
    assert lines, "client log is empty"
    seen = set()
    for line in lines:
        fields = line.split(maxsplit=3)
        assert len(fields) == 4 and fields[1] in LOG_TAGS, line
        assert re.match(r"^\S+ \[[IDWE]\] pid=\d+ \S", line), line
        assert fields[2].startswith("pid="), line
        seen.add(fields[1])
    assert seen == set(LOG_TAGS), f"missing log tags: {set(LOG_TAGS) - seen}"
    print("PASS file logs preserve timestamp/pid and cover I, D, W and E with one-space tags", flush=True)


def smoke(cli, agent, work, evidence, embedded):
    harness = SmokeHarness(cli, agent, work, evidence, embedded)
    harness.prepare_sshd()
    verify_cli_validation(harness)

    with TcpGate(harness.ssh_port) as gate, (work / "sshd.log").open("w") as server_log, socket.socket() as echo:
        harness.gate = gate
        harness.echo = echo
        with harness.known_hosts.open("a") as hosts:
            hosts.write(f"[127.0.0.1]:{gate.port} {' '.join(harness.public_key)}\n")
        echo.bind(("127.0.0.1", 0))
        echo.listen(128)
        echo.settimeout(10)
        harness.target_port = echo.getsockname()[1]
        harness.publish_base = [
            "publish", "--local", str(harness.target_port),
            "--proxy-port", str(harness.relay_port),
        ]
        harness.connect_base = [
            "connect", "--local", str(harness.access_port),
            "--proxy-port", str(harness.relay_port),
        ]
        server = harness.commands.popen(
            [harness.sshd, "-D", "-e", "-f", harness.configuration],
            stdout=server_log, stderr=server_log,
        )
        try:
            wait_for_sshd(server, harness.ssh_port, work / "sshd.log", deadline=12)
            server.mark_phase("ready")
            verify_host_key_prompt_lines(harness)
            if embedded:
                verify_embedded_install(harness)
            verify_agent_install_and_check(harness)
            publisher, accessor = verify_tunnel_and_transfer(harness, server)
            verify_kill_and_speed(harness, publisher, accessor)
            verify_offline_recovery(harness)
            verify_service_interrupts(harness)
        except Exception:
            for path in sorted(work.glob("*.log")):
                print(f"\n{path.name}\n{path.read_text()}", flush=True)
            raise
        finally:
            stop_processes([*harness.tasks, server])
            if evidence:
                logs = evidence / "fixture-logs"
                logs.mkdir(exist_ok=True)
                for pattern in ("*.log", "*.stdout", "*.stderr"):
                    for path in work.glob(pattern):
                        shutil.copy2(path, logs / path.name)
    verify_file_log_tags(harness)
    return harness.metrics


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=pathlib.Path)
    parser.add_argument("agent", type=pathlib.Path)
    parser.add_argument("--embedded", action="store_true", help="also exercise embedded relay agent installation")
    parser.add_argument("--evidence", type=pathlib.Path, help="measure published data and save Linux results here")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="spx-", dir="/tmp") as directory:
        metrics = smoke(
            args.cli.resolve(strict=True),
            args.agent.resolve(strict=True),
            pathlib.Path(directory),
            args.evidence,
            args.embedded,
        )
