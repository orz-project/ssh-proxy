use std::process::{Command, Stdio};

fn command(language: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ssh-proxy"));
    command.env("SSH_PROXY_LANG", language).stdin(Stdio::null());
    command
}

#[test]
fn explicit_interactive_help_is_available_without_a_terminal_on_every_platform() {
    for (language, expected) in [
        ("zh", "进入内置交互提示符"),
        ("en", "built-in command prompt"),
    ] {
        let output = command(language)
            .args(["interactive", "--help"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains(expected), "{help}");
        assert!(help.contains("Tab"));
        assert!(help.contains(if language == "zh" {
            "↑/↓"
        } else {
            "Up/Down"
        }));
        assert!(help.contains("500"));
        assert!(help.contains("Windows"));
        assert!(help.contains("Linux"));
        assert!(help.contains("Android"));
    }
}

#[test]
fn redirected_interactive_mode_fails_without_starting_a_prompt() {
    for (language, expected) in [("zh", "均连接到终端"), ("en", "connected to a terminal")] {
        let output = command(language).arg("interactive").output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("ssh-proxy> "));
    }
}
