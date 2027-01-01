//! Bounded expansion of OpenSSH Include paths.

use crate::diagnostic::{LocalizedError, LocalizedText};
use glob::{MatchOptions, Pattern};
use std::{
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
};

pub(crate) struct IncludeBudget {
    pub(crate) remaining_entries: usize,
    pub(crate) remaining_work: usize,
}

impl Default for IncludeBudget {
    fn default() -> Self {
        Self {
            remaining_entries: 16_384,
            remaining_work: 16 * 1024 * 1024,
        }
    }
}

impl IncludeBudget {
    fn consume(&mut self, work: usize) -> io::Result<()> {
        self.remaining_work = self.remaining_work.checked_sub(work).ok_or_else(limit)?;
        Ok(())
    }

    fn entry(&mut self, path: &Path) -> io::Result<()> {
        self.remaining_entries = self.remaining_entries.checked_sub(1).ok_or_else(limit)?;
        self.consume(path.as_os_str().len().saturating_add(1))
    }
}

enum Segment {
    Literal(OsString),
    Wildcard(Pattern),
    Recursive,
}

pub(crate) fn expand(
    pattern: &Path,
    budget: &mut IncludeBudget,
    max_matches: usize,
) -> io::Result<Vec<PathBuf>> {
    if pattern.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    budget.consume(pattern.as_os_str().len())?;
    let require_directory = pattern
        .to_string_lossy()
        .chars()
        .next_back()
        .is_some_and(std::path::is_separator);
    let mut root = PathBuf::new();
    let mut segments = Vec::new();
    for component in pattern.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => root.push(component.as_os_str()),
            Component::Normal(text) => {
                let text = text.to_str().ok_or_else(|| {
                    LocalizedError::into_io(
                        io::ErrorKind::InvalidInput,
                        LocalizedText::key("app.diagnostic.ssh.include_utf8"),
                    )
                })?;
                let compiled = Pattern::new(text).map_err(io::Error::other)?;
                if text == "**" {
                    if !matches!(segments.last(), Some(Segment::Recursive)) {
                        segments.push(Segment::Recursive);
                    }
                } else if text.contains(['*', '?', '[']) {
                    segments.push(Segment::Wildcard(compiled));
                } else {
                    segments.push(Segment::Literal(component.as_os_str().to_owned()));
                }
            }
            Component::CurDir | Component::ParentDir => {
                segments.push(Segment::Literal(component.as_os_str().to_owned()));
            }
        }
    }
    let mut pending = vec![(root, 0)];
    let mut matches = Vec::new();
    while let Some((path, index)) = pending.pop() {
        if index == segments.len() {
            if !require_directory || path.is_dir() {
                add_match(&mut matches, path, max_matches)?;
            }
            continue;
        }
        if let Segment::Literal(text) = &segments[index] {
            let path = path.join(text);
            budget.entry(&path)?;
            if fs::symlink_metadata(&path).is_ok() {
                pending.push((path, index + 1));
            }
            continue;
        }
        let directory = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            &path
        };
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        if matches!(segments[index], Segment::Recursive) && index + 1 < segments.len() {
            pending.push((path.clone(), index + 1));
        }
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let child = path.join(&name);
            budget.entry(&child)?;
            match &segments[index] {
                Segment::Recursive
                    if !name.as_encoded_bytes().starts_with(b".") && child.is_dir() =>
                {
                    if index + 1 == segments.len() {
                        add_match(&mut matches, child.clone(), max_matches)?;
                    }
                    pending.push((child, index));
                }
                Segment::Wildcard(pattern) if matches_name(pattern, &name, budget)? => {
                    pending.push((child, index + 1));
                }
                _ => {}
            }
        }
        if let Segment::Wildcard(pattern) = &segments[index]
            && pattern.as_str().starts_with('.')
        {
            for special in [".", ".."] {
                if matches_name(pattern, special.as_ref(), budget)? {
                    let child = path.join(special);
                    budget.entry(&child)?;
                    pending.push((child, index + 1));
                }
            }
        }
    }
    matches.sort();
    Ok(matches)
}

fn matches_name(
    pattern: &Pattern,
    name: &std::ffi::OsStr,
    budget: &mut IncludeBudget,
) -> io::Result<bool> {
    let Some(name) = name.to_str() else {
        return Ok(false);
    };
    budget.consume(
        pattern
            .as_str()
            .len()
            .saturating_mul(name.len().saturating_add(1)),
    )?;
    Ok(pattern.matches_with(
        name,
        MatchOptions {
            require_literal_leading_dot: true,
            ..MatchOptions::new()
        },
    ))
}

fn add_match(matches: &mut Vec<PathBuf>, path: PathBuf, max_matches: usize) -> io::Result<()> {
    if matches.len() >= max_matches {
        return Err(LocalizedError::into_io(
            io::ErrorKind::InvalidData,
            LocalizedText::key("app.diagnostic.ssh.include_file_limit"),
        ));
    }
    matches.push(path);
    Ok(())
}

fn limit() -> io::Error {
    LocalizedError::into_io(
        io::ErrorKind::InvalidData,
        LocalizedText::key("app.diagnostic.ssh.include_expansion_limit"),
    )
}
