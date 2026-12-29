use sha2::{Digest, Sha256};
use std::process::Command;

const HELP: &str = concat!(
    "SSH Proxy relay agent\n",
    "\n",
    "Usage: ssh-proxy-agent <COMMAND>\n",
    "\n",
    "Commands:\n",
    "    stdio   Run the framed control transport on stdio\n",
    "    digest  Print agent version, size, and SHA-256 JSON\n",
    "\n",
    "Options:\n",
    "    -h, --help  Print help\n",
    "    --version   Print version\n",
);

const USAGE_ERROR: &str =
    "[E] Invalid arguments\n    Usage  ssh-proxy-agent stdio | digest | --version\n";

fn agent(argument: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ssh-proxy-agent"))
        .arg(argument)
        .env_remove("NO_COLOR")
        .env("TERM", "xterm-256color")
        .output()
        .unwrap()
}

fn expected_digest() -> String {
    let executable = std::fs::read(env!("CARGO_BIN_EXE_ssh-proxy-agent")).unwrap();
    format!(
        "{{\"version\":\"{}\",\"size\":{},\"sha256\":\"{}\"}}\n",
        env!("CARGO_PKG_VERSION"),
        executable.len(),
        hex::encode(Sha256::digest(&executable)),
    )
}

#[test]
fn version_output_is_tagged_as_human_output() {
    let output = agent("--version");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("[I] ssh-proxy-agent {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn help_output_is_untagged_and_uncolored() {
    for argument in ["--help", "-h"] {
        let output = agent(argument);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        assert_eq!(help, HELP);
        assert!(!help.contains('\x1b'), "help must not use color: {help}");
    }
}

#[test]
fn digest_keeps_its_machine_readable_output() {
    let output = agent("digest");
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text, expected_digest());
    assert_eq!(text.lines().count(), 1);
    assert!(text.starts_with('{'));
    let digest: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(digest.as_object().unwrap().len(), 3);
    assert_eq!(digest["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        digest["size"],
        std::fs::metadata(env!("CARGO_BIN_EXE_ssh-proxy-agent"))
            .unwrap()
            .len()
    );
    let sha256 = digest["sha256"].as_str().unwrap();
    assert_eq!(sha256.len(), 64);
    assert!(sha256.bytes().all(|byte| byte.is_ascii_hexdigit()));
}

#[test]
fn invocation_errors_use_e_tag_without_changing_exit_code() {
    for argument in [Some("not-a-command"), Some("--unknown"), None] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ssh-proxy-agent"));
        if let Some(argument) = argument {
            command.arg(argument);
        }
        let output = command
            .env_remove("NO_COLOR")
            .env("TERM", "xterm-256color")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(stderr, USAGE_ERROR);
        assert_eq!(stderr.matches("[E]").count(), 1);
        assert!(
            !stderr.contains('\x1b'),
            "redirected stderr must not use color: {stderr}"
        );
    }
}

#[cfg(target_os = "linux")]
fn agent_terminal(
    argument: &str,
    stderr_terminal: bool,
    no_color: Option<&str>,
    term: &str,
) -> (std::process::Output, String) {
    use std::{fs::File, io::Read, os::fd::FromRawFd, process::Stdio, ptr};

    let mut master = -1;
    let mut slave = -1;
    // SAFETY: Both descriptor outputs are live, and null optional termios
    // and window-size pointers request the system defaults.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
            )
        },
        0
    );
    // SAFETY: openpty returned two valid, uniquely owned descriptors.
    let (mut master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
    let mut command = Command::new(env!("CARGO_BIN_EXE_ssh-proxy-agent"));
    command
        .arg(argument)
        .env_remove("NO_COLOR")
        .env("TERM", term)
        .stdin(Stdio::null());
    if let Some(value) = no_color {
        command.env("NO_COLOR", value);
    }
    if stderr_terminal {
        command.stdout(Stdio::piped()).stderr(slave);
    } else {
        command.stdout(slave).stderr(Stdio::piped());
    }
    let child = command.spawn().unwrap();
    drop(command);
    let output = child.wait_with_output().unwrap();
    let mut bytes = Vec::new();
    let mut buffer = [0; 1024];
    loop {
        match master.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => bytes.extend_from_slice(&buffer[..count]),
            // Linux signals the closing of the slave with EIO.
            Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
            Err(error) => panic!("cannot read agent terminal output: {error}"),
        }
    }
    (output, String::from_utf8(bytes).unwrap())
}

#[cfg(target_os = "linux")]
#[test]
fn help_on_real_stdout_tty_never_uses_tags_or_colors() {
    for argument in ["--help", "-h"] {
        for (no_color, term) in [
            (None, "xterm-256color"),
            (Some(""), "xterm-256color"),
            (Some("1"), "xterm-256color"),
            (Some("0"), "xterm-256color"),
            (None, "dumb"),
        ] {
            let (output, help) = agent_terminal(argument, false, no_color, term);
            assert!(output.status.success());
            assert!(output.stderr.is_empty());
            assert_eq!(help.replace("\r\n", "\n"), HELP);
            assert!(!help.contains('\x1b'), "help must not use color: {help}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn error_colors_follow_real_stderr_tty_and_environment_controls() {
    for (no_color, term, colored) in [
        (None, "xterm-256color", true),
        (Some(""), "xterm-256color", true),
        (Some("1"), "xterm-256color", false),
        (Some("0"), "xterm-256color", false),
        (None, "dumb", false),
    ] {
        let (output, stderr) = agent_terminal("not-a-command", true, no_color, term);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let prefix = if colored {
            "\x1b[31m[E]\x1b[0m "
        } else {
            "[E] "
        };
        assert_eq!(
            stderr.replace("\r\n", "\n"),
            format!(
                "{prefix}Invalid arguments\n    Usage  ssh-proxy-agent stdio | digest | --version\n"
            ),
        );
        assert_eq!(stderr.matches("[E]").count(), 1);
        assert_eq!(stderr.matches('\x1b').count(), usize::from(colored) * 2);
        assert_eq!(stderr.contains('\x1b'), colored, "{stderr}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn version_colors_follow_real_stdout_tty_and_environment_controls() {
    for (no_color, term, colored) in [
        (None, "xterm-256color", true),
        (Some(""), "xterm-256color", true),
        (Some("1"), "xterm-256color", false),
        (Some("0"), "xterm-256color", false),
        (None, "dumb", false),
    ] {
        let (output, stdout) = agent_terminal("--version", false, no_color, term);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let prefix = if colored {
            "\x1b[36m[I]\x1b[0m "
        } else {
            "[I] "
        };
        assert_eq!(
            stdout.replace("\r\n", "\n"),
            format!("{prefix}ssh-proxy-agent {}\n", env!("CARGO_PKG_VERSION")),
        );
        assert_eq!(stdout.matches('\x1b').count(), usize::from(colored) * 2);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn color_detection_is_independent_for_stdout_and_stderr() {
    let (output, terminal) = agent_terminal("--version", true, None, "xterm-256color");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("[I] ssh-proxy-agent {}\n", env!("CARGO_PKG_VERSION")),
    );
    assert!(terminal.is_empty());

    let (output, terminal) = agent_terminal("not-a-command", false, None, "xterm-256color");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stderr).unwrap(), USAGE_ERROR);
    assert!(terminal.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn digest_on_real_stdout_tty_stays_raw_json_without_tags_or_colors() {
    let (output, digest) = agent_terminal("digest", false, None, "xterm-256color");
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(digest.replace("\r\n", "\n"), expected_digest());
    assert!(!digest.contains('\x1b'));
}
