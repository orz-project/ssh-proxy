use crate::console::completion::*;
use crate::{args, console::input, locale::Language};
use clap::{Arg, Command};
use std::path::PathBuf;
use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

fn command() -> Command {
    let mut command = args::command_for_language(Language::English);
    command.build();
    command
}

fn replacements(line: &str) -> Vec<String> {
    complete(line, line.len(), &command())
        .1
        .into_iter()
        .map(|candidate| candidate.replacement)
        .collect()
}

fn parsed_arguments(line: &str) -> Vec<String> {
    match input::parse(line).unwrap().unwrap() {
        input::Input::Arguments(arguments) => arguments,
        input::Input::Exit => panic!("expected arguments"),
    }
}

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ssh-proxy-completion-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, "test").unwrap();
        path
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn completes_root_nested_commands_and_prompt_builtins() {
    for (line, expected) in [
        ("pub", "publish"),
        ("conn", "connect"),
        ("agent ch", "check"),
        ("config sh", "show"),
        ("help pub", "publish"),
        ("help agent ch", "check"),
        ("ssh-proxy agent in", "install"),
        ("SSH-PROXY.EXE config sh", "show"),
        ("ex", "exit"),
        ("QU", "quit"),
        ("he", "help"),
    ] {
        assert_eq!(replacements(line), [expected], "{line}");
    }
    assert_eq!(replacements("con"), ["config", "connect"]);
    assert!(replacements("help ex").is_empty());
    assert!(replacements("exit ").is_empty());
}

#[test]
fn options_follow_the_clap_command_and_do_not_leak_other_subcommands() {
    assert_eq!(
        replacements("publish --rel"),
        ["--relay", "--relay-agent-path"]
    );
    for command in ["publish", "connect", "kill", "speed"] {
        assert_eq!(replacements(&format!("{command} --pro")), ["--proxy-port"]);
    }
    assert!(replacements("list --pro").is_empty());
    assert_eq!(replacements("publish --loc"), ["--local"]);
    assert_eq!(replacements("connect --loc"), ["--local"]);
    assert!(replacements("list --loc").is_empty());
    assert_eq!(replacements("web --dis"), ["--disable-auth"]);
    assert!(replacements("publish --dis").is_empty());
    assert!(replacements("publish -").contains(&"-h".to_owned()));
    assert!(!replacements("publish -").contains(&"-V".to_owned()));
    assert!(replacements("-").contains(&"-V".to_owned()));
    let root = replacements("");
    assert!(root.contains(&"publish".to_owned()));
    assert!(root.contains(&"--relay".to_owned()));
    assert_eq!(
        root.iter()
            .filter(|candidate| candidate.as_str() == "--relay")
            .count(),
        1
    );
}

#[test]
fn values_are_completed_without_mistaking_them_for_commands() {
    assert_eq!(replacements("publish --log-level d"), ["debug"]);
    assert_eq!(replacements("--retry o"), ["off", "on"]);
    assert_eq!(replacements("--retry-delay a"), ["auto"]);
    assert!(replacements("--relay ag").is_empty());
    assert!(replacements("publish --local con").is_empty());
    assert!(replacements("--relay-agent-path ./").is_empty());
    assert_eq!(replacements("--relay agent config s"), ["show"]);
    assert_eq!(replacements("--relay=agent ag"), ["agent"]);
    assert!(replacements("--not-an-option ag").is_empty());
    assert!(replacements("list arbitrary --").is_empty());
}

#[test]
fn supports_equals_and_parser_possible_values() {
    assert_eq!(replacements("--log-level=d"), ["--log-level=debug"]);
    assert_eq!(replacements("--retry=o"), ["--retry=off", "--retry=on"]);
    assert_eq!(replacements("--retry-delay=a"), ["--retry-delay=auto"]);
    let mut command =
        Command::new("test").arg(Arg::new("mode").long("mode").value_parser(["fast", "slow"]));
    command.build();
    let (_, candidates) = complete("--mode f", 8, &command);
    assert_eq!(candidates[0].replacement, "fast");
    let (_, candidates) = complete("--mode=s", 8, &command);
    assert_eq!(candidates[0].replacement, "--mode=slow");
}

#[test]
fn cursor_offsets_are_utf8_safe_and_only_use_the_prefix_for_context() {
    let line = "--relay 中继 pub --json";
    let position = line.find("pub").unwrap() + 3;
    let (start, candidates) = complete(line, position, &command());
    assert_eq!(start, line.find("pub").unwrap());
    assert_eq!(candidates[0].replacement, "publish");
    assert_eq!(token_end(line, position), position);
    let line = "publish --relay office";
    let (start, candidates) = complete(line, 3, &command());
    assert_eq!(start, 0);
    assert_eq!(candidates[0].replacement, "publish");
    assert_eq!(token_end(line, 3), 7);
    assert!(complete("中", 1, &command()).1.is_empty());
    assert!(complete("pub", 100, &command()).1.is_empty());
}

#[test]
fn unclosed_quotes_are_accepted_and_completions_close_them() {
    assert_eq!(replacements("\"pub"), ["\"publish\""]);
    assert_eq!(replacements("help 'pub"), ["'publish'"]);
    assert_eq!(replacements("--log-level=\"d"), ["--log-level=\"debug\""]);
    let line = "help \"publish\" --json";
    let position = line.find("publish").unwrap() + 3;
    let (start, candidates) = complete(line, position, &command());
    assert_eq!(start, 5);
    assert_eq!(candidates[0].replacement, "\"publish\"");
    assert_eq!(token_end(line, position), 14);
}

#[test]
fn local_files_and_directories_are_quoted_without_corrupting_paths() {
    let directory = Directory::new();
    let file = directory.file("alice data.key");
    let nested = directory.0.join("nested dir");
    std::fs::create_dir(&nested).unwrap();
    for (prefix, option) in [
        ("--identity", "--identity"),
        ("--known-hosts", "--known-hosts"),
        ("--config", "--config"),
    ] {
        let line = format!("{prefix} \"{}/al", directory.0.display());
        let (start, candidates) = complete(&line, line.len(), &command());
        assert_eq!(candidates.len(), 1);
        let completed = format!("{}{}", &line[..start], candidates[0].replacement);
        let arguments = parsed_arguments(&completed);
        assert_eq!(arguments.len(), 2);
        assert_eq!(arguments[0], option);
        assert_eq!(Path::new(&arguments[1]), file.as_path(),);
        assert!(candidates[0].replacement.starts_with('"'));
        assert!(candidates[0].replacement.ends_with('"'));
    }
    let line = format!("--config=\"{}/al", directory.0.display());
    let candidate = replacements(&line).remove(0);
    let arguments = parsed_arguments(&candidate);
    assert_eq!(arguments.len(), 1);
    assert_eq!(
        Path::new(arguments[0].strip_prefix("--config=").unwrap()),
        file.as_path(),
    );
    assert!(candidate.starts_with("--config=\""));
    assert!(candidate.ends_with('"'));
    let line = format!("agent install \"{}/nest", directory.0.display());
    let (start, candidates) = complete(&line, line.len(), &command());
    assert_eq!(candidates.len(), 1);
    let completed = format!("{}{}", &line[..start], candidates[0].replacement);
    // The typed slash is retained on Windows as well as Unix.
    let expected = format!("{}/nested dir/", directory.0.display());
    let arguments = parsed_arguments(&completed);
    assert_eq!(arguments[..2], ["agent", "install"]);
    assert_eq!(Path::new(&arguments[2]), Path::new(&expected));
    assert!(arguments[2].ends_with('/'));
}

#[test]
fn no_options_are_offered_after_double_dash() {
    assert!(replacements("-- ").is_empty());
    let directory = Directory::new();
    let file = directory.file("binary");
    let line = format!("agent install -- \"{}/bin", directory.0.display());
    let (start, candidates) = complete(&line, line.len(), &command());
    assert_eq!(candidates.len(), 1);
    let arguments = parsed_arguments(&format!("{}{}", &line[..start], candidates[0].replacement));
    assert_eq!(arguments.len(), 4);
    assert_eq!(arguments[..3], ["agent", "install", "--"]);
    assert_eq!(Path::new(&arguments[3]), file.as_path(),);
}

#[test]
fn equals_in_a_positional_path_is_not_mistaken_for_an_option() {
    let directory = Directory::new();
    let file = directory.file("name=value");
    let line = format!("agent install \"{}/name=v", directory.0.display());
    let (start, candidates) = complete(&line, line.len(), &command());
    assert_eq!(candidates.len(), 1);
    let arguments = parsed_arguments(&format!("{}{}", &line[..start], candidates[0].replacement));
    assert_eq!(arguments.len(), 3);
    assert_eq!(arguments[..2], ["agent", "install"]);
    assert_eq!(Path::new(&arguments[2]), file.as_path(),);
    let mut command = Command::new("test").arg(Arg::new("file").value_parser(["--config=value"]));
    command.build();
    let line = "-- --config=v";
    let (_, candidates) = complete(line, line.len(), &command);
    assert_eq!(candidates[0].replacement, "--config=value");
}

#[test]
fn literal_backslashes_survive_quoting_and_full_token_scanning() {
    let path = "C:\\Users\\Alice Smith\\";
    let quoted = quote_value(path, Some('"'));
    assert_eq!(quoted, "\"C:\\Users\\Alice Smith\\\"");
    assert_eq!(
        parsed_arguments(&format!("--identity {quoted}")),
        ["--identity", path]
    );
    assert_eq!(
        replacements(&format!("--identity {quoted} pub")),
        ["publish"]
    );
}

#[test]
fn relative_filenames_starting_with_a_dash_are_not_inserted_as_options() {
    assert_eq!(path_candidate("", "-binary", false, '/'), "./-binary");
    assert_eq!(path_candidate("", "-dir", true, '\\'), ".\\-dir\\");
    assert_eq!(path_candidate("./", "-binary", false, '/'), "./-binary");
}

#[cfg(windows)]
#[test]
fn windows_file_prefixes_ignore_case_and_preserve_the_real_filename() {
    let directory = Directory::new();
    let file = directory.file("MixedCase.KEY");
    let line = format!("--identity \"{}/mixed", directory.0.display());
    let (start, candidates) = complete(&line, line.len(), &command());
    assert_eq!(candidates.len(), 1);
    let arguments = parsed_arguments(&format!("{}{}", &line[..start], candidates[0].replacement));
    assert_eq!(Path::new(&arguments[1]), file.as_path());
    assert!(arguments[1].ends_with("/MixedCase.KEY"));
}

#[cfg(not(windows))]
#[test]
fn file_prefixes_remain_case_sensitive_on_other_platforms() {
    let directory = Directory::new();
    directory.file("MixedCase.KEY");
    let line = format!("--identity \"{}/mixed", directory.0.display());
    assert!(replacements(&line).is_empty());
}

#[cfg(unix)]
#[test]
fn filenames_with_quotes_round_trip_and_terminal_controls_are_not_offered() {
    let directory = Directory::new();
    let file = directory.file("both'\"quotes");
    directory.file("bad\u{1b}[31mname");
    let line = format!("--identity \"{}/", directory.0.display());
    let (start, candidates) = complete(&line, line.len(), &command());
    assert_eq!(candidates.len(), 1);
    assert!(!candidates[0].display.contains('\u{1b}'));
    let arguments = parsed_arguments(&format!("{}{}", &line[..start], candidates[0].replacement));
    assert_eq!(Path::new(&arguments[1]), file.as_path(),);
}
