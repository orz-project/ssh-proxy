//! Resolve SSH destinations and jump hosts from user and system OpenSSH configuration.

pub(crate) mod expand;
pub(crate) mod include_glob;
pub(crate) mod parser;

pub(crate) use expand::expand_home;

use crate::{
    config::{AppConfig, MAX_CONFIG_BYTES},
    diagnostic::LocalizedText,
};
pub(crate) use expand::{Destination, expand_hostname};
use expand::{invalid, invalid_text, parse_connect_timeout, parse_port};
use parser::{HostOptions, collect_options};
pub(crate) use parser::{Rule, collect_options_with_budget, load_configs};
use serde::Serialize;
use ssh_proxy_core::{AuthMode, Config, Endpoint, home_dir};
use std::{collections::HashSet, io, path::Path};

/// Summary of one concrete `Host` alias from the SSH configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SshHostEntry {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub proxy_jump: Option<String>,
}

fn load_defaults() -> io::Result<Vec<Rule>> {
    let user = home_dir().map(|home| home.join(".ssh/config"));
    let system_dir = cfg!(target_os = "linux").then(|| Path::new("/etc/ssh"));
    load_configs(user.as_deref(), system_dir)
}

/// Lists concrete SSH host aliases using the same configuration as connection resolution.
pub fn list_hosts() -> io::Result<Vec<SshHostEntry>> {
    list_hosts_from_rules(&load_defaults()?)
}

pub(crate) fn list_hosts_from_rules(rules: &[Rule]) -> io::Result<Vec<SshHostEntry>> {
    const MAX_ALIASES: usize = 1024;
    // Listing resolves every alias, unlike resolving one destination. Bound
    // that multiplicative work as well as copies of shared option values.
    const MAX_RESOLUTION_WORK: usize = 64 * 1024 * 1024;

    fn collect_aliases(
        rules: &[Rule],
        seen: &mut HashSet<String>,
        out: &mut Vec<String>,
    ) -> io::Result<()> {
        let mut skip_match = false;
        for rule in rules {
            match rule {
                Rule::Host(patterns) => {
                    skip_match = false;
                    for pattern in patterns {
                        if pattern.is_empty()
                            || pattern.len() > 253
                            || pattern.starts_with('!')
                            || pattern.contains('*')
                            || pattern.contains('?')
                        {
                            continue;
                        }
                        if seen.insert(pattern.to_ascii_lowercase()) {
                            if out.len() == MAX_ALIASES {
                                return Err(invalid("app.diagnostic.ssh.alias_count"));
                            }
                            out.push(pattern.clone());
                        }
                    }
                }
                Rule::Include(child) if !skip_match => collect_aliases(child, seen, out)?,
                Rule::SkipMatch => skip_match = true,
                _ => {}
            }
        }
        Ok(())
    }

    let mut seen = HashSet::new();
    let mut aliases = Vec::new();
    collect_aliases(rules, &mut seen, &mut aliases)?;
    let mut remaining_work = MAX_RESOLUTION_WORK;
    let mut remaining_output = MAX_CONFIG_BYTES;

    aliases
        .into_iter()
        .map(|alias| {
            let options = collect_options_with_budget(rules, &alias, Some(&mut remaining_work))?;
            let hostname = options
                .first("hostname")
                .and_then(|raw| expand_hostname(raw, &alias).ok());
            let user = options.first("user");
            let port = options
                .first("port")
                .and_then(|value| value.parse::<u16>().ok())
                .filter(|&port| port > 0);
            let proxy_jump = options
                .first("proxyjump")
                .filter(|value| !value.eq_ignore_ascii_case("none"));
            let output_bytes = alias.len()
                + hostname.as_ref().map_or(0, String::len)
                + user.map_or(0, str::len)
                + proxy_jump.map_or(0, str::len)
                + 64;
            remaining_output = remaining_output
                .checked_sub(output_bytes)
                .ok_or_else(|| invalid("app.diagnostic.ssh.alias_output"))?;
            Ok(SshHostEntry {
                alias,
                hostname,
                user: user.map(str::to_owned),
                port,
                proxy_jump: proxy_jump.map(str::to_owned),
            })
        })
        .collect()
}

pub fn resolve(
    destination: &str,
    relay_user: Option<&str>,
    relay_port: Option<u16>,
    defaults: &AppConfig,
    identity: Option<&Path>,
    known_hosts: Option<&Path>,
) -> io::Result<Config> {
    resolve_with_timeout(
        destination,
        relay_user,
        relay_port,
        defaults,
        identity,
        known_hosts,
        None,
    )
}

pub(crate) fn resolve_with_timeout(
    destination: &str,
    relay_user: Option<&str>,
    relay_port: Option<u16>,
    defaults: &AppConfig,
    identity: Option<&Path>,
    known_hosts: Option<&Path>,
    connect_timeout_secs: Option<u64>,
) -> io::Result<Config> {
    let rules = load_defaults()?;
    let mut target = Destination::parse(destination)?;
    target.user = relay_user.or(target.user);
    target.port = relay_port.or(target.port);
    connection(
        &rules,
        target,
        defaults,
        identity,
        known_hosts,
        connect_timeout_secs,
    )
}

pub(crate) fn connection(
    rules: &[Rule],
    target: Destination<'_>,
    defaults: &AppConfig,
    identity: Option<&Path>,
    known_hosts: Option<&Path>,
    connect_timeout_secs: Option<u64>,
) -> io::Result<Config> {
    let options = collect_options(rules, target.host);
    let target_host = target.host.to_ascii_lowercase();
    let mut config = Config {
        relay: endpoint(&target, &options, defaults, identity, known_hosts)?,
        retry: defaults.retry,
        retry_delay: defaults.retry_delay,
        ..Config::default()
    };
    if let Some(timeout) = connect_timeout_secs {
        config.connect_timeout_secs = timeout;
    } else if let Some(timeout) = options.first("connecttimeout") {
        config.connect_timeout_secs = parse_connect_timeout(timeout)?;
    }
    if let Some(jumps) = options
        .first("proxyjump")
        .filter(|value| !value.eq_ignore_ascii_case("none"))
    {
        let mut visiting = vec![target_host];
        expand_jumps(rules, jumps, defaults, &mut visiting, &mut config.jumps)?;
    }
    Ok(config)
}

fn expand_jumps(
    rules: &[Rule],
    jump_spec: &str,
    defaults: &AppConfig,
    visiting: &mut Vec<String>,
    jumps: &mut Vec<Endpoint>,
) -> io::Result<()> {
    for name in jump_spec
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // Ancestors have not been appended yet, but also consume hop slots.
        if jumps.len() + visiting.len() > 4 {
            return Err(invalid("app.diagnostic.ssh.jump_count"));
        }
        let jump = Destination::parse(name)?;
        let key = jump.host.to_ascii_lowercase();
        if visiting.contains(&key) {
            return Err(invalid_text(LocalizedText::message(
                "app.diagnostic.ssh.jump_cycle",
                &[("host", jump.host.to_owned())],
            )));
        }
        visiting.push(key);
        let jump_options = collect_options(rules, jump.host);
        if let Some(nested) = jump_options
            .first("proxyjump")
            .filter(|value| !value.eq_ignore_ascii_case("none"))
        {
            expand_jumps(rules, nested, defaults, visiting, jumps)?;
        }
        jumps.push(endpoint(&jump, &jump_options, defaults, None, None)?);
        visiting.pop();
    }
    Ok(())
}

fn endpoint(
    target: &Destination<'_>,
    options: &HostOptions<'_>,
    defaults: &AppConfig,
    identity: Option<&Path>,
    known_hosts: Option<&Path>,
) -> io::Result<Endpoint> {
    let mut endpoint = Endpoint {
        host: match options.first("hostname") {
            Some(host) => expand_hostname(host, target.host)?,
            None => target.host.into(),
        },
        ..Endpoint::default()
    };
    if let Some(user) = target.user.or_else(|| options.first("user")) {
        endpoint.user = user.into();
    }
    if endpoint.user.len() > 256 || endpoint.user.is_empty() {
        return Err(invalid("app.diagnostic.ssh.user_length"));
    }
    if let Some(port) = target.port {
        endpoint.port = port;
    } else if let Some(port) = options.first("port") {
        endpoint.port = parse_port(port)?;
    }
    if options
        .first("identitiesonly")
        .is_some_and(|value| value.eq_ignore_ascii_case("yes"))
    {
        endpoint.auth = AuthMode::Key;
    }
    // Path tokens must see the final host, user and port, including caller overrides.
    if let Some(path) = identity {
        endpoint.identities = vec![expand_home(path)];
        endpoint.explicit_identity = true;
    } else if !options.identity_files.is_empty() {
        let mut paths = Vec::new();
        for raw in &options.identity_files {
            if raw.eq_ignore_ascii_case("none") {
                endpoint.skip_default_identity_files = true;
            } else {
                paths.push(expand::expand(raw, target.host, &endpoint)?);
            }
        }
        endpoint.identities = paths;
    } else if let Some(path) = defaults.identity.as_deref() {
        endpoint.identities = vec![expand_home(path)];
        endpoint.explicit_identity = true;
    }
    if let Some(path) = known_hosts {
        endpoint.known_hosts = vec![expand_home(path)];
    } else if let Some(known_hosts) = &options.known_hosts {
        if known_hosts
            .iter()
            .any(|path| path.eq_ignore_ascii_case("none"))
        {
            return Err(invalid("app.diagnostic.ssh.known_hosts_none"));
        }
        let mut paths = Vec::with_capacity(known_hosts.len());
        for raw in known_hosts {
            paths.push(expand::expand(raw, target.host, &endpoint)?);
        }
        endpoint.known_hosts = paths;
    } else if let Some(path) = &defaults.known_hosts {
        endpoint.known_hosts = vec![expand_home(path)];
    }
    Ok(endpoint)
}
