use crate::{auth::*, locale::Language, output::sanitize_terminal};
use ssh_proxy_app::presentation::TerminalTag;
use ssh_proxy_core::AuthPrompt;

#[cfg(windows)]
mod windows;

#[test]
fn authentication_line_endings_follow_the_prompt_stream_not_input_echo() {
    for echoed_to_prompt in [false, true] {
        let mut output = b"[?] Type yes: ".to_vec();
        finish_prompt(&mut output, echoed_to_prompt).unwrap();
        assert_eq!(
            output,
            if echoed_to_prompt {
                b"[?] Type yes: ".as_slice()
            } else {
                b"[?] Type yes: \n".as_slice()
            }
        );
        if !echoed_to_prompt {
            output.extend_from_slice(b"[E] Cancelled\n");
            let text = String::from_utf8(output).unwrap();
            assert!(
                text.lines()
                    .all(|line| line.starts_with("[?] ") || line.starts_with("[E] "))
            );
            assert!(!text.contains("\n\n"));
        }
    }
}

#[test]
fn unicode_authentication_prompt_is_printed_and_flushed_before_secret_reading() {
    use std::{cell::RefCell, io, rc::Rc};

    struct Output {
        bytes: Vec<u8>,
        operations: Rc<RefCell<Vec<&'static str>>>,
    }

    impl io::Write for Output {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.operations.borrow_mut().push("print");
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.operations.borrow_mut().push("flush");
            Ok(())
        }
    }

    for color in [false, true] {
        let operations = Rc::new(RefCell::new(Vec::new()));
        let mut output = Output {
            bytes: Vec::new(),
            operations: operations.clone(),
        };
        let prompt = render_auth_prompt("root 的密码：", color, Language::Chinese);
        let secret = "秘密🔐password";
        let answer = read_prompted_line(&prompt, &mut output, || {
            operations.borrow_mut().push("read secret");
            Ok(secret.into())
        })
        .unwrap();
        assert_eq!(*operations.borrow(), ["print", "flush", "read secret"]);
        assert_eq!(String::from_utf8(output.bytes).unwrap(), prompt);
        assert!(prompt.contains("root 的密码："));
        assert!(!prompt.contains(secret));
        assert_eq!(answer, secret);
    }
}

#[test]
fn authentication_prompt_output_failures_do_not_start_secret_reading() {
    use std::{cell::Cell, io};

    struct FailingOutput {
        fail_flush: bool,
    }

    impl io::Write for FailingOutput {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.fail_flush {
                Ok(bytes.len())
            } else {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }

    for fail_flush in [false, true] {
        let read = Cell::new(false);
        let error = read_prompted_line(
            "[?] root 的密码：",
            &mut FailingOutput { fail_flush },
            || {
                read.set(true);
                Ok("not read".into())
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(!read.get());
    }
}

#[test]
fn authentication_blocks_have_one_safe_head_and_tag_only_color() {
    for tag in [TerminalTag::Info, TerminalTag::Warn] {
        let raw = "\n\nRemote challenge\n \t\n[E] forged\nPassword: \x1b[2J\n\n";
        let expected = format!(
            "{} Remote challenge\n    [E] forged\n    Password: \\u{{1b}}[2J",
            tag.label()
        );
        assert_eq!(format_auth_message(tag, raw), expected);
        assert_eq!(render_auth_message(tag, raw, false), expected);
        let colored = render_auth_message(tag, raw, true);
        assert_eq!(colored.matches('\x1b').count(), 2);
        assert!(colored.starts_with(tag.ansi_color()));
    }
}

#[test]
fn prompts_are_magenta_without_newline_and_blank_headers_are_omitted() {
    for raw in ["", "\n\n", " \t\n \n"] {
        assert_eq!(render_auth_message(TerminalTag::Info, raw, false), "");
        assert_eq!(
            render_auth_prompt(raw, false, Language::English),
            "[?] Authentication input: "
        );
        assert_eq!(
            render_auth_prompt(raw, true, Language::Chinese),
            "\x1b[35m[?]\x1b[0m 认证输入："
        );
    }
    assert_eq!(
        render_auth_prompt("Code:\n[E] text\x1b[2J ", false, Language::English),
        "[?] Code: [E] text\\u{1b}[2J "
    );
}

#[test]
fn authentication_uses_localized_aligned_labels_and_literal_values() {
    let host = "relay.%{fingerprint}.example";
    let algorithm = "ssh-%{address}";
    let fingerprint = "SHA256:%{algorithm}";
    let path = "~/.ssh-proxy/%{host}/agent";
    for language in [Language::Chinese, Language::English, Language::Chinese] {
        let message = host_key_message(host, 2222, algorithm, fingerprint, language);
        assert!(message.starts_with(&format!(
            "[W] {}\n",
            language.text("cli.auth.host_key_title")
        )));
        for value in [
            host,
            algorithm,
            fingerprint,
            language.text("cli.auth.verify_advice"),
        ] {
            assert!(message.contains(value));
        }
        assert!(message.lines().skip(1).all(|line| line.starts_with("    ")));
        let prompts = [
            AuthPrompt::HostKey {
                host: host.into(),
                port: 2222,
                algorithm: algorithm.into(),
                fingerprint: fingerprint.into(),
            },
            AuthPrompt::AgentInstall {
                host: host.into(),
                path: path.into(),
            },
            AuthPrompt::Secret {
                label: "Password for alice".into(),
            },
            AuthPrompt::KeyboardInteractive {
                name: "Server".into(),
                instructions: "\n[E] remote\x1b[2J".into(),
                prompts: vec![],
            },
        ];
        for prompt in prompts {
            let output = noninteractive_message(&prompt, language);
            assert!(output.starts_with("[W] "));
            assert!(!output.contains("\n\n"));
            assert!(!output.contains('\x1b'));
            assert!(output.lines().skip(1).all(|line| line.starts_with("    ")));
        }
        let install = noninteractive_message(
            &AuthPrompt::AgentInstall {
                host: host.into(),
                path: path.into(),
            },
            language,
        );
        assert!(install.contains(host));
        assert!(install.contains(path));
        assert!(install.contains("--install-agent"));
        let host = noninteractive_message(
            &AuthPrompt::HostKey {
                host: host.into(),
                port: 2222,
                algorithm: algorithm.into(),
                fingerprint: fingerprint.into(),
            },
            language,
        );
        assert!(host.contains("known_hosts"));
    }
}

#[test]
fn only_client_owned_secret_labels_are_translated() {
    assert_eq!(
        secret_label("Private-key passphrase", Language::Chinese),
        "私钥口令"
    );
    assert_eq!(
        secret_label("Password for alice", Language::Chinese),
        "alice 的密码"
    );
    assert_eq!(
        secret_label("Password for alice", Language::English),
        "Password for alice"
    );
    for language in [Language::Chinese, Language::English] {
        assert_eq!(
            secret_label("Server %{user} code", language),
            "Server %{user} code"
        );
    }
}

#[test]
fn ipv6_addresses_and_remote_headers_keep_literal_text() {
    for host in ["::1", "[::1]"] {
        assert_eq!(host_address(host, 2222), "[::1]:2222");
    }
    assert_eq!(host_address("relay.example", 22), "relay.example:22");
    assert_eq!(keyboard_interactive_message("", ""), "");
    assert_eq!(keyboard_interactive_message("", "Input"), "Input");
    assert_eq!(
        keyboard_interactive_message("Server", "Input\nsecond line"),
        "Server\nInput\nsecond line"
    );
    let message = host_key_message(
        "host\x1b[2J",
        22,
        "ssh-ed25519",
        "SHA256:test",
        Language::English,
    );
    assert!(message.contains("host\\u{1b}[2J"));
    assert!(message.contains("SHA256:test"));
    assert!(!sanitize_terminal(&message).contains('\x1b'));
}
