use super::{
    expand::{expand_home, invalid, invalid_text},
    include_glob::{self, IncludeBudget},
};
use crate::{config::MAX_CONFIG_BYTES, diagnostic::LocalizedText, presentation::Language};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

pub(crate) enum Rule {
    Host(Vec<String>),
    SkipMatch,
    Include(Vec<Rule>),
    Option(String, Vec<String>),
}

#[derive(Default)]
pub(crate) struct HostOptions<'a> {
    first_values: BTreeMap<&'a str, &'a str>,
    pub(super) identity_files: Vec<&'a str>,
    pub(super) known_hosts: Option<Vec<&'a str>>,
}

impl<'a> HostOptions<'a> {
    pub(super) fn first(&self, key: &str) -> Option<&'a str> {
        self.first_values.get(key).copied()
    }
}

pub(super) fn collect_options<'a>(rules: &'a [Rule], host: &str) -> HostOptions<'a> {
    collect_options_with_budget(rules, host, None).expect("unlimited option collection cannot fail")
}

pub(crate) fn collect_options_with_budget<'a>(
    rules: &'a [Rule],
    host: &str,
    mut budget: Option<&mut usize>,
) -> io::Result<HostOptions<'a>> {
    fn consume(budget: &mut Option<&mut usize>, work: usize) -> io::Result<()> {
        if let Some(remaining) = budget {
            **remaining = remaining
                .checked_sub(work)
                .ok_or_else(|| invalid("app.diagnostic.ssh.alias_work"))?;
        }
        Ok(())
    }

    fn visit<'a>(
        rules: &'a [Rule],
        host: &str,
        out: &mut HostOptions<'a>,
        budget: &mut Option<&mut usize>,
    ) -> io::Result<()> {
        let mut active = true;
        for rule in rules {
            consume(budget, 1)?;
            match rule {
                Rule::Host(patterns) => {
                    if budget.is_some() {
                        for pattern in patterns {
                            // Classifying a pattern also scans its bytes. A
                            // long literal must not evade the shared budget.
                            consume(budget, pattern.len().saturating_add(1))?;
                            let work = if pattern.contains(['*', '?']) {
                                pattern.len().saturating_mul(host.len().saturating_add(1))
                            } else {
                                pattern.len().min(host.len()).saturating_add(1)
                            };
                            consume(budget, work)?;
                        }
                    }
                    active = matches_host(patterns, host);
                }
                Rule::SkipMatch => active = false,
                Rule::Include(child) if active => visit(child, host, out, budget)?,
                Rule::Option(keyword, values) if active => match keyword.as_str() {
                    "identityfile" => {
                        if let Some(first) = values.first() {
                            out.identity_files.push(first.as_str());
                        }
                    }
                    "userknownhostsfile" => {
                        out.known_hosts
                            .get_or_insert_with(|| values.iter().map(String::as_str).collect());
                    }
                    _ => {
                        if let Some(first) = values.first() {
                            // OpenSSH takes the first value specified for a matching host.
                            out.first_values
                                .entry(keyword.as_str())
                                .or_insert(first.as_str());
                        }
                    }
                },
                _ => {}
            }
        }
        Ok(())
    }
    let mut out = HostOptions::default();
    visit(rules, host, &mut out, &mut budget)?;
    Ok(out)
}

pub(crate) fn load_configs(
    user: Option<&Path>,
    system_dir: Option<&Path>,
) -> io::Result<Vec<Rule>> {
    let mut reader = Reader::default();
    let mut rules = Vec::new();
    // Each root starts outside any previous Host/Match block, but shares the
    // read limits and contributes to the same first-value-wins option set.
    if let Some(path) = user
        && path.try_exists()?
    {
        let dir = path.parent().unwrap_or(Path::new("."));
        rules.push(Rule::Include(reader.read(path, dir)?));
    }
    if let Some(dir) = system_dir {
        let path = dir.join("ssh_config");
        if path.try_exists()? {
            rules.push(Rule::Include(reader.read(&path, dir)?));
        } else {
            // A present ssh_config controls the order and scope of its Includes.
            // Only use the default drop-ins directly on systems without one.
            reader.include(dir, "ssh_config.d/*.conf", &mut rules)?;
        }
    }
    Ok(rules)
}

const MAX_FILES: usize = 1024;

#[derive(Default)]
struct Reader {
    stack: Vec<PathBuf>,
    files: usize,
    bytes: usize,
    directives: usize,
    includes: IncludeBudget,
}

impl Reader {
    fn include(
        &mut self,
        ssh_directory: &Path,
        pattern: &str,
        rules: &mut Vec<Rule>,
    ) -> io::Result<()> {
        // Even nested relative Includes start at ~/.ssh or /etc/ssh.
        let pattern = ssh_directory.join(expand_home(Path::new(pattern)));
        for child in include_glob::expand(&pattern, &mut self.includes, MAX_FILES - self.files)? {
            rules.push(Rule::Include(self.read(&child, ssh_directory)?));
        }
        Ok(())
    }

    fn read(&mut self, path: &Path, ssh_directory: &Path) -> io::Result<Vec<Rule>> {
        // Configuration roots and Includes are optional. A stale symlink or a
        // file removed during expansion must not hide the remaining config.
        // Only ignore absence while resolving/opening this file: errors from
        // nested Includes or subsequent security/parser checks still propagate.
        let path = match fs::canonicalize(path) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        if self.stack.len() >= 16 || self.stack.contains(&path) {
            return Err(invalid_text(LocalizedText::message(
                "app.diagnostic.ssh.include_cycle",
                &[("path", path.display().to_string())],
            )));
        }
        if self.files == MAX_FILES {
            return Err(invalid("app.diagnostic.ssh.include_count"));
        }
        self.files += 1;
        let mut source = String::new();
        // Includes may live outside ~/.ssh (or resolve through symlinks). A
        // FIFO must not block before the byte budget can even be enforced.
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() {
            return Err(invalid_text(LocalizedText::message(
                "app.diagnostic.ssh.regular_config",
                &[("path", path.display().to_string())],
            )));
        }
        file.take((MAX_CONFIG_BYTES - self.bytes) as u64 + 1)
            .read_to_string(&mut source)?;
        self.bytes += source.len();
        if self.bytes > MAX_CONFIG_BYTES {
            return Err(invalid("app.diagnostic.ssh.config_size"));
        }
        self.stack.push(path.clone());
        let mut rules = Vec::new();
        for (index, line) in source.lines().enumerate() {
            let mut words = split(line).map_err(|message| {
                invalid_text(LocalizedText::with_path_prefix(
                    format!("{}:{}", path.display(), index + 1),
                    LocalizedText::literal(message),
                ))
            })?;
            if words.is_empty() {
                continue;
            }
            self.directives += 1;
            if self.directives > 10_000 {
                return Err(invalid("app.diagnostic.ssh.directive_count"));
            }
            let keyword = words.remove(0).to_ascii_lowercase();
            match keyword.as_str() {
                "host" => rules.push(Rule::Host(words)),
                "match" => rules.push(Rule::SkipMatch),
                "include" => {
                    for pattern in words {
                        self.include(ssh_directory, &pattern, &mut rules)?;
                    }
                }
                "hostname" | "user" | "port" | "identityfile" | "identitiesonly"
                | "userknownhostsfile" | "proxyjump" | "connecttimeout" => {
                    if words.is_empty() {
                        return Err(invalid_text(LocalizedText::with_path_prefix(
                            format!("{}:{}", path.display(), index + 1),
                            LocalizedText::message(
                                "app.diagnostic.ssh.missing_value",
                                &[("keyword", keyword.clone())],
                            ),
                        )));
                    }
                    rules.push(Rule::Option(keyword, words));
                }
                _ => {}
            }
        }
        self.stack.pop();
        Ok(rules)
    }
}

pub(crate) fn split(line: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            // A backslash before an ordinary character is part of the path.
            if !ch.is_whitespace() && !matches!(ch, '\\' | '\'' | '"' | '#' | '=') {
                word.push('\\');
            }
            word.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if quote == Some(ch) {
            quote = None;
            continue;
        }
        if quote.is_none() && (ch == '\'' || ch == '"') {
            quote = Some(ch);
            continue;
        }
        if quote.is_none() && ch == '#' {
            break;
        }
        if quote.is_none()
            && (ch.is_whitespace()
                || (ch == '=' && (words.is_empty() || (words.len() == 1 && word.is_empty()))))
        {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        } else {
            word.push(ch);
        }
    }
    if escaped || quote.is_some() {
        return Err(Language::English.text("app.diagnostic.ssh.unclosed_value"));
    }
    if !word.is_empty() {
        words.push(word);
    }
    Ok(words)
}

fn matches_host(patterns: &[String], host: &str) -> bool {
    let mut matches = false;
    for pattern in patterns {
        let (negative, text) = match pattern.strip_prefix('!') {
            Some(p) => (true, p),
            None => (false, pattern.as_str()),
        };
        if ssh_proxy_core::matches_host_pattern(host.as_bytes(), text.as_bytes()) {
            if negative {
                return false;
            }
            matches = true;
        }
    }
    matches
}
