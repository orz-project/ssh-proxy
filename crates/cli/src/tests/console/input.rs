use crate::console::input::{Input, parse};

fn arguments(line: &str) -> Vec<String> {
    match parse(line).unwrap().unwrap() {
        Input::Arguments(arguments) => arguments,
        Input::Exit => panic!("expected command arguments"),
    }
}

#[test]
fn ignores_empty_and_whitespace_input() {
    for line in ["", " ", "\t\r\n", "\u{3000}\t"] {
        assert_eq!(parse(line), Ok(None));
    }
}

#[test]
fn accepts_subcommands_without_an_executable_prefix() {
    assert_eq!(
        arguments("publish --relay office --local 8080 --proxy-port 9000"),
        [
            "publish",
            "--relay",
            "office",
            "--local",
            "8080",
            "--proxy-port",
            "9000",
        ]
    );
    assert_eq!(
        arguments("  config\tshow  --json "),
        ["config", "show", "--json"]
    );
}

#[test]
fn accepts_an_optional_executable_prefix() {
    for name in ["ssh-proxy", "ssh-proxy.exe", "SSH-PROXY.EXE"] {
        assert_eq!(
            arguments(&format!("{name} list --relay office")),
            ["list", "--relay", "office"]
        );
        assert!(arguments(name).is_empty());
    }
    assert_eq!(
        arguments("ssh-proxy-agent digest"),
        ["ssh-proxy-agent", "digest"]
    );
}

#[test]
fn handles_exit_and_help_without_a_shell() {
    for line in ["exit", "quit", "EXIT", "ssh-proxy.exe quit"] {
        assert_eq!(parse(line), Ok(Some(Input::Exit)));
    }
    assert_eq!(arguments("exit extra"), ["exit", "extra"]);
    assert_eq!(arguments("help"), ["--help"]);
    assert_eq!(arguments("ssh-proxy HELP"), ["--help"]);
    assert_eq!(arguments("help publish"), ["publish", "--help"]);
    assert_eq!(
        arguments("help agent install"),
        ["agent", "install", "--help"]
    );
    assert_eq!(arguments("publish help"), ["publish", "help"]);
}

#[test]
fn quotes_preserve_windows_paths_and_trailing_backslashes() {
    assert_eq!(
        arguments(r#"list --relay office --identity "C:\Users\Alice Smith\.ssh\id_ed25519""#),
        [
            "list",
            "--relay",
            "office",
            "--identity",
            r"C:\Users\Alice Smith\.ssh\id_ed25519"
        ]
    );
    assert_eq!(
        arguments(r"agent install --path 'C:\Program Files\SSH Proxy\agent.exe'"),
        [
            "agent",
            "install",
            "--path",
            r"C:\Program Files\SSH Proxy\agent.exe"
        ]
    );
    assert_eq!(
        arguments(r"--config C:\Users\Alice\config.json"),
        ["--config", r"C:\Users\Alice\config.json"]
    );
    assert_eq!(
        arguments(r#"--config "C:\Users\Alice Smith\""#),
        ["--config", r"C:\Users\Alice Smith\"]
    );
    assert_eq!(
        arguments(r"--config C:\Users\Alice\"),
        ["--config", r"C:\Users\Alice\"]
    );
}

#[test]
fn preserves_empty_quoted_arguments_and_concatenates_fragments() {
    assert_eq!(
        arguments(r#"publish --device "" --relay ''"#),
        ["publish", "--device", "", "--relay", ""]
    );
    assert_eq!(
        arguments(r#"--device pre"middle part"'suffix'"#),
        ["--device", "premiddle partsuffix"]
    );
    assert_eq!(
        arguments(r#"--device "Alice's PC" --relay 'host"name'"#),
        ["--device", "Alice's PC", "--relay", "host\"name"]
    );
    assert_eq!(arguments(r#"""''"#), [""]);
}

#[test]
fn preserves_unicode_and_treats_shell_operators_as_literal_arguments() {
    assert_eq!(
        arguments("publish --device '办公 电脑' --relay 中继"),
        ["publish", "--device", "办公 电脑", "--relay", "中继"]
    );
    assert_eq!(
        arguments(r"list | other > file && %USERNAME% $HOME"),
        [
            "list",
            "|",
            "other",
            ">",
            "file",
            "&&",
            "%USERNAME%",
            "$HOME"
        ]
    );
}

#[test]
fn rejects_unclosed_quotes() {
    for line in [
        "'",
        "\"",
        "list --relay 'office",
        "--device \"PC'",
        r"--path 'C:\",
    ] {
        assert_eq!(parse(line), Err("UNCLOSED_QUOTE"));
    }
}
