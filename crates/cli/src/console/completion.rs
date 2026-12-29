//! Local, command-aware candidates for the built-in prompt. No shell is run.

use clap::{Arg, Command, ValueHint};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub display: String,
    pub replacement: String,
}

pub(crate) fn complete(line: &str, position: usize, command: &Command) -> (usize, Vec<Candidate>) {
    if position > line.len() || !line.is_char_boundary(position) {
        return (line.len(), Vec::new());
    }
    let words = words(line);
    let current = words
        .iter()
        .position(|word| word.start <= position && position <= word.end);
    let start = current.map_or(position, |index| words[index].start);
    let raw = &line[start..position];
    let prefix = decode(raw);
    let previous = &words
        [..current.unwrap_or_else(|| words.iter().take_while(|word| word.end < position).count())];
    let mut context = Context::new(command);
    let mut previous = previous.iter();
    if previous.clone().next().is_some_and(|word| {
        word.value.eq_ignore_ascii_case("ssh-proxy")
            || word.value.eq_ignore_ascii_case("ssh-proxy.exe")
    }) {
        previous.next();
    }
    for word in previous {
        context.consume(&word.value);
    }
    if !context.valid {
        return (start, Vec::new());
    }
    let mut candidates = BTreeMap::new();
    let mut add = |value: String, option_prefix: &str| {
        let replacement = replacement(&value, raw, option_prefix);
        let display = crate::output::sanitize_terminal(&format!("{option_prefix}{value}"));
        candidates.insert(
            replacement.clone(),
            Candidate {
                display,
                replacement,
            },
        );
    };
    if let Some(argument) = context.pending {
        for value in values(argument, &prefix) {
            add(value, "");
        }
    } else if !context.positional_only
        && !context.help
        && prefix.starts_with('-')
        && let Some((name, value)) = prefix.split_once('=')
    {
        if let Some(argument) = context.option(name)
            && argument.get_action().takes_values()
        {
            for candidate in values(argument, value) {
                add(candidate, &format!("{name}="));
            }
        }
    } else if prefix.starts_with('-') && !context.positional_only && !context.help {
        for name in context.option_names(&prefix) {
            add(name, "");
        }
    } else {
        if !context.positional_only {
            for child in context
                .command
                .get_subcommands()
                .filter(|child| !child.is_hide_set())
            {
                for name in child.get_name_and_visible_aliases() {
                    if name.starts_with(&prefix) {
                        add(name.to_owned(), "");
                    }
                }
            }
            if std::ptr::eq(context.command, command) && !context.help {
                for name in ["help", "exit", "quit"] {
                    if name.starts_with(&prefix.to_ascii_lowercase()) {
                        add(name.to_owned(), "");
                    }
                }
                if !prefix.is_empty() {
                    for name in ["ssh-proxy", "ssh-proxy.exe"] {
                        if name.starts_with(&prefix.to_ascii_lowercase()) {
                            add(name.to_owned(), "");
                        }
                    }
                }
            }
        }
        if let Some(argument) = context.positional() {
            for value in values(argument, &prefix) {
                add(value, "");
            }
        }
        if prefix.is_empty() && !context.positional_only && !context.help {
            for name in context.option_names("") {
                add(name, "");
            }
        }
    }
    (start, candidates.into_values().collect())
}

/// The editor must replace the entire current token, not only its prefix.
/// Otherwise completing with a cursor in the middle duplicates the old suffix.
pub(crate) fn token_end(line: &str, position: usize) -> usize {
    if position > line.len() || !line.is_char_boundary(position) {
        return line.len();
    }
    words(line)
        .into_iter()
        .find(|word| word.start <= position && position <= word.end)
        .map_or(position, |word| word.end)
}

struct Word {
    start: usize,
    end: usize,
    value: String,
}

fn words(line: &str) -> Vec<Word> {
    let mut result = Vec::new();
    let mut start = None;
    let mut quote = None;
    for (index, character) in line.char_indices() {
        if let Some(delimiter) = quote {
            if character == delimiter {
                quote = None;
            }
        } else if matches!(character, '\'' | '"') {
            start.get_or_insert(index);
            quote = Some(character);
        } else if character.is_whitespace() {
            if let Some(start) = start.take() {
                result.push(Word {
                    start,
                    end: index,
                    value: decode(&line[start..index]),
                });
            }
        } else {
            start.get_or_insert(index);
        }
    }
    if let Some(start) = start {
        result.push(Word {
            start,
            end: line.len(),
            value: decode(&line[start..]),
        });
    }
    result
}

fn decode(raw: &str) -> String {
    let mut result = String::new();
    let mut quote = None;
    for character in raw.chars() {
        if let Some(delimiter) = quote {
            if character == delimiter {
                quote = None;
            } else {
                result.push(character);
            }
        } else if matches!(character, '\'' | '"') {
            quote = Some(character);
        } else {
            result.push(character);
        }
    }
    result
}

pub(crate) struct Context<'a> {
    root: &'a Command,
    command: &'a Command,
    pending: Option<&'a Arg>,
    positional_count: usize,
    positional_only: bool,
    help: bool,
    valid: bool,
}

impl<'a> Context<'a> {
    fn new(command: &'a Command) -> Self {
        Self {
            root: command,
            command,
            pending: None,
            positional_count: 0,
            positional_only: false,
            help: false,
            valid: true,
        }
    }

    fn consume(&mut self, word: &str) {
        if self.pending.take().is_some() {
            return;
        }
        if word == "--" && !self.help {
            self.positional_only = true;
            return;
        }
        if !self.positional_only && !self.help && word.starts_with('-') {
            if word.starts_with("--") {
                let (name, inline) = word
                    .split_once('=')
                    .map_or((word, false), |(name, _)| (name, true));
                if let Some(argument) = self.option(name) {
                    if argument.get_action().takes_values() && !inline {
                        self.pending = Some(argument);
                    }
                } else {
                    self.valid = false;
                }
            } else {
                for (index, short) in word[1..].char_indices() {
                    let Some(argument) = self.argument_by_short(short) else {
                        self.valid = false;
                        break;
                    };
                    if argument.get_action().takes_values() {
                        if 1 + index + short.len_utf8() == word.len() {
                            self.pending = Some(argument);
                        }
                        break;
                    }
                }
            }
            return;
        }
        if !self.positional_only {
            if std::ptr::eq(self.command, self.root) && word.eq_ignore_ascii_case("help") {
                self.help = true;
                return;
            }
            if let Some(command) = self.command.find_subcommand(word) {
                self.command = command;
                self.positional_count = 0;
                return;
            }
        }
        if self.positional().is_some() && !self.help {
            self.positional_count += 1;
        } else {
            self.valid = false;
        }
    }

    fn arguments(&self) -> impl Iterator<Item = &'a Arg> {
        self.command.get_arguments().chain(
            self.root
                .get_arguments()
                .filter(|argument| argument.is_global_set()),
        )
    }

    fn option(&self, name: &str) -> Option<&'a Arg> {
        if let Some(long) = name.strip_prefix("--") {
            self.arguments().find(|argument| {
                argument.get_long() == Some(long)
                    || argument
                        .get_all_aliases()
                        .is_some_and(|aliases| aliases.contains(&long))
            })
        } else {
            let short = name.strip_prefix('-')?;
            let mut characters = short.chars();
            let character = characters.next()?;
            if characters.next().is_some() {
                return None;
            }
            self.argument_by_short(character)
        }
    }

    fn argument_by_short(&self, short: char) -> Option<&'a Arg> {
        self.arguments().find(|argument| {
            argument
                .get_short_and_visible_aliases()
                .is_some_and(|aliases| aliases.contains(&short))
        })
    }

    fn option_names(&self, prefix: &str) -> Vec<String> {
        let mut result = Vec::new();
        for argument in self.arguments().filter(|argument| !argument.is_hide_set()) {
            if let Some(names) = argument.get_long_and_visible_aliases() {
                for name in names {
                    let name = format!("--{name}");
                    if name.starts_with(prefix) {
                        result.push(name);
                    }
                }
            }
            if !prefix.is_empty()
                && let Some(names) = argument.get_short_and_visible_aliases()
            {
                for name in names {
                    let name = format!("-{name}");
                    if name.starts_with(prefix) {
                        result.push(name);
                    }
                }
            }
        }
        result
    }

    fn positional(&self) -> Option<&'a Arg> {
        self.command
            .get_positionals()
            .filter(|argument| !argument.is_hide_set())
            .find(|argument| argument.get_index() == Some(self.positional_count + 1))
    }
}

fn values(argument: &Arg, prefix: &str) -> Vec<String> {
    let fixed: &[&str] = match argument.get_id().as_str() {
        "log_level" => &["debug", "info", "warn", "error", "off"],
        "retry" => &["on", "off", "0"],
        "retry_delay" => &["auto"],
        _ => &[],
    };
    let mut result: Vec<_> = fixed
        .iter()
        .copied()
        .filter(|value| value.starts_with(prefix))
        .map(str::to_owned)
        .collect();
    result.extend(
        argument
            .get_possible_values()
            .into_iter()
            .filter(|value| !value.is_hide_set() && value.get_name().starts_with(prefix))
            .map(|value| value.get_name().to_owned()),
    );
    if argument.get_id().as_str() != "agent_path"
        && matches!(
            argument.get_value_hint(),
            ValueHint::AnyPath | ValueHint::FilePath | ValueHint::DirPath
        )
    {
        result.extend(paths(
            prefix,
            argument.get_value_hint() == ValueHint::DirPath,
        ));
    }
    result
}

fn paths(prefix: &str, directories_only: bool) -> Vec<String> {
    if prefix == "~" {
        return home()
            .and_then(|home| home.into_os_string().into_string().ok())
            .map(|home| vec![format!("{home}{}", std::path::MAIN_SEPARATOR)])
            .unwrap_or_default();
    }
    let split = prefix
        .char_indices()
        .filter(|(_, character)| *character == '/' || cfg!(windows) && *character == '\\')
        .map(|(index, character)| (index + character.len_utf8(), character))
        .next_back();
    let (directory, fragment, separator) = split.map_or(
        ("", prefix, std::path::MAIN_SEPARATOR),
        |(index, separator)| (&prefix[..index], &prefix[index..], separator),
    );
    let (lookup, directory) = if directory.is_empty() {
        (PathBuf::from("."), directory.to_owned())
    } else if directory.starts_with("~/") || cfg!(windows) && directory.starts_with("~\\") {
        let Some(home) = home() else {
            return Vec::new();
        };
        let Some(home_text) = home.to_str() else {
            return Vec::new();
        };
        (
            home.join(&directory[2..]),
            format!("{home_text}{separator}{}", &directory[2..]),
        )
    } else {
        (PathBuf::from(directory), directory.to_owned())
    };
    let Ok(entries) = std::fs::read_dir(lookup) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.chars().any(char::is_control)
            || !(name.starts_with(fragment)
                || cfg!(windows) && name.to_lowercase().starts_with(&fragment.to_lowercase()))
        {
            continue;
        }
        let is_directory = entry.path().is_dir();
        if directories_only && !is_directory {
            continue;
        }
        result.push(path_candidate(&directory, name, is_directory, separator));
    }
    result
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn path_candidate(
    directory: &str,
    name: &str,
    is_directory: bool,
    separator: char,
) -> String {
    // Quoting alone does not prevent Clap from interpreting a leading '-' as
    // another option. An explicit relative path does, including positional paths.
    let directory = if directory.is_empty() && name.starts_with('-') {
        format!(".{separator}")
    } else {
        directory.to_owned()
    };
    format!(
        "{directory}{name}{}",
        if is_directory {
            separator.to_string()
        } else {
            String::new()
        }
    )
}

fn replacement(value: &str, raw: &str, option_prefix: &str) -> String {
    let first = raw
        .chars()
        .next()
        .filter(|character| matches!(character, '\'' | '"'));
    if let Some(quote) = first {
        quote_value(&format!("{option_prefix}{value}"), Some(quote))
    } else {
        let preferred = raw
            .strip_prefix(option_prefix)
            .and_then(|value| value.chars().next())
            .filter(|character| matches!(character, '\'' | '"'));
        format!("{option_prefix}{}", quote_value(value, preferred))
    }
}

pub(crate) fn quote_value(value: &str, preferred: Option<char>) -> String {
    if preferred.is_none()
        && !value
            .chars()
            .any(|character| character.is_whitespace() || matches!(character, '\'' | '"'))
    {
        return value.to_owned();
    }
    for quote in [preferred.unwrap_or('"'), '"', '\''] {
        if !value.contains(quote) {
            return format!("{quote}{value}{quote}");
        }
    }
    // The prompt does not treat backslashes as escapes. Represent a literal
    // double quote in a single-quoted fragment between double-quoted fragments.
    format!("\"{}\"", value.replace('"', "\"'\"'\""))
}
