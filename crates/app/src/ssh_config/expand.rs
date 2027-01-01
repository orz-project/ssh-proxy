use crate::{
    config::MAX_CONFIG_BYTES,
    diagnostic::{LocalizedError, LocalizedText},
};
use ssh_proxy_core::{Endpoint, home_dir};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) struct Destination<'a> {
    pub(crate) host: &'a str,
    pub(crate) user: Option<&'a str>,
    pub(crate) port: Option<u16>,
}

impl<'a> Destination<'a> {
    pub(crate) fn parse(destination: &'a str) -> io::Result<Self> {
        let (user, address) = match destination.rsplit_once('@') {
            Some((user, address)) => (Some(user), address),
            None => (None, destination),
        };
        let (host, port) = if let Some(bracketed) = address.strip_prefix('[') {
            let (host, suffix) = bracketed
                .split_once(']')
                .ok_or_else(|| invalid("app.diagnostic.ssh.ipv6_bracket"))?;
            let port = if suffix.is_empty() {
                None
            } else {
                Some(
                    suffix
                        .strip_prefix(':')
                        .ok_or_else(|| invalid("app.diagnostic.ssh.destination_suffix"))?,
                )
            };
            (host, port)
        } else if address.matches(':').count() == 1 {
            let (host, port) = address.split_once(':').unwrap();
            (host, Some(port))
        } else {
            (address, None)
        };
        if host.is_empty() || host.len() > 253 || user == Some("") {
            return Err(invalid("app.diagnostic.ssh.invalid_destination"));
        }
        Ok(Self {
            host,
            user,
            port: port.map(parse_port).transpose()?,
        })
    }
}

pub(super) fn parse_port(value: &str) -> io::Result<u16> {
    value
        .parse()
        .ok()
        .filter(|port| *port > 0)
        .ok_or_else(|| invalid("app.diagnostic.ssh.port"))
}

pub(crate) fn parse_connect_timeout(mut value: &str) -> io::Result<u64> {
    let invalid_timeout = || invalid("app.diagnostic.ssh.connect_timeout");
    if value.is_empty() {
        return Err(invalid_timeout());
    }
    let mut seconds = 0_u64;
    while !value.is_empty() {
        let digits = value
            .find(|ch: char| !ch.is_ascii_digit())
            .unwrap_or(value.len());
        let amount = value[..digits]
            .parse::<u64>()
            .map_err(|_| invalid_timeout())?;
        value = &value[digits..];
        let multiplier = match value.as_bytes().first() {
            None => 1,
            Some(b's' | b'S') => 1,
            Some(b'm' | b'M') => 60,
            Some(b'h' | b'H') => 60 * 60,
            Some(b'd' | b'D') => 24 * 60 * 60,
            Some(b'w' | b'W') => 7 * 24 * 60 * 60,
            _ => return Err(invalid_timeout()),
        };
        seconds = amount
            .checked_mul(multiplier)
            .and_then(|amount| seconds.checked_add(amount))
            .ok_or_else(invalid_timeout)?;
        if !value.is_empty() {
            value = &value[1..];
        }
    }
    // Keep the core's existing 1..=300 second validation separate from syntax.
    Ok(seconds)
}

pub(crate) fn expand_hostname(value: &str, alias: &str) -> io::Result<String> {
    let mut host = String::new();
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match (ch, chars.peek()) {
            ('%', Some('h')) => {
                chars.next();
                host.push_str(alias);
            }
            ('%', Some('%')) => {
                chars.next();
                host.push('%');
            }
            // Preserve literal text, including IPv6 zone identifiers.
            _ => host.push(ch),
        }
        // Match the core's host length limit while expanding repeated %h tokens.
        if host.len() > 253 {
            return Err(invalid("app.diagnostic.ssh.hostname_size"));
        }
    }
    Ok(host)
}

pub(crate) fn expand_home(path: &Path) -> PathBuf {
    if let Ok(relative) = path.strip_prefix("~")
        && let Some(home) = home_dir()
    {
        return home.join(relative);
    }
    path.to_path_buf()
}

pub(crate) fn expand(value: &str, alias: &str, relay: &Endpoint) -> io::Result<PathBuf> {
    let mut text = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if text.len() >= MAX_CONFIG_BYTES {
            return Err(invalid("app.diagnostic.ssh.path_size"));
        }
        if ch != '%' {
            text.push(ch);
            continue;
        }
        match chars.next() {
            Some('%') => text.push('%'),
            Some('h') => text.push_str(&relay.host),
            Some('n') => text.push_str(alias),
            Some('r') => text.push_str(&relay.user),
            Some('p') => text.push_str(&relay.port.to_string()),
            Some('d') => text.push_str(&home_dir().unwrap_or_default().to_string_lossy()),
            _ => {
                return Err(invalid("app.diagnostic.ssh.path_token"));
            }
        }
    }
    Ok(expand_home(Path::new(&text)))
}

pub(super) fn invalid(key: &str) -> io::Error {
    LocalizedError::invalid_data_text(LocalizedText::key(key))
}

pub(super) fn invalid_text(text: LocalizedText) -> io::Error {
    LocalizedError::invalid_data_text(text)
}
