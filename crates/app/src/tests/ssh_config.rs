mod expand;
mod include_glob;
mod parser;

use crate::config::AppConfig;
use crate::ssh_config::*;
use ssh_proxy_core::Config;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn resolve_text(source: &str, destination: &str) -> io::Result<Config> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("config");
    fs::write(&path, source)?;
    connection(
        &load(&path)?,
        Destination::parse(destination)?,
        &AppConfig::default(),
        None,
        None,
    )
}

#[test]
fn preserves_windows_path_separators() {
    let relay = resolve_text(
        r#"Host office
IdentityFile "C:\Users\My Account\.ssh\id_ed25519"
UserKnownHostsFile D:\Data\known_hosts"#,
        "user@office",
    )
    .unwrap()
    .relay;
    assert_eq!(
        relay.identities,
        vec![PathBuf::from(r"C:\Users\My Account\.ssh\id_ed25519")]
    );
    assert_eq!(
        relay.known_hosts,
        vec![PathBuf::from(r"D:\Data\known_hosts")]
    );
}

#[test]
fn collects_multiple_identity_and_known_hosts_files() {
    let relay = resolve_text(
        "Host office\n IdentityFile first-key\n IdentityFile second-key\n UserKnownHostsFile kh1 kh2\n",
        "user@office",
    )
    .unwrap()
    .relay;
    assert_eq!(
        relay.identities,
        vec![PathBuf::from("first-key"), PathBuf::from("second-key")]
    );
    assert_eq!(
        relay.known_hosts,
        vec![PathBuf::from("kh1"), PathBuf::from("kh2")]
    );
}

#[test]
fn disabled_known_hosts_never_falls_back_to_other_trust_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config");
    fs::write(
        &path,
        "Host office\n UserKnownHostsFile none\nHost *\n UserKnownHostsFile fallback-hosts\n",
    )
    .unwrap();
    let rules = load(&path).unwrap();
    let defaults = AppConfig {
        known_hosts: Some("global-hosts".into()),
        ..Default::default()
    };
    let target = || Destination::parse("alice@office").unwrap();
    let error = connection(&rules, target(), &defaults, None, None).unwrap_err();
    assert!(error.to_string().contains("UserKnownHostsFile none"));
    // An explicit override supplies a trust file and can resolve the destination.
    let config = connection(
        &rules,
        target(),
        &defaults,
        None,
        Some(Path::new("explicit-hosts")),
    )
    .unwrap();
    assert_eq!(
        config.relay.known_hosts,
        vec![PathBuf::from("explicit-hosts")]
    );
}

#[test]
fn recursively_expands_proxy_jump_and_rejects_cycles() {
    let cfg = resolve_text(
        "Host target\n ProxyJump jump1\n\
         Host jump1\n HostName j1.example\n ProxyJump jump2\n\
         Host jump2\n HostName j2.example\n User j2user\n",
        "alice@target",
    )
    .unwrap();
    assert_eq!(cfg.jumps.len(), 2);
    assert_eq!(cfg.jumps[0].host, "j2.example");
    assert_eq!(cfg.jumps[0].user, "j2user");
    assert_eq!(cfg.jumps[1].host, "j1.example");

    let cycle =
        resolve_text("Host a\n ProxyJump b\nHost b\n ProxyJump a\n", "alice@a").unwrap_err();
    assert_eq!(cycle.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn proxy_jump_limit_bounds_recursion_before_expanding_the_whole_chain() {
    let mut source = String::from("Host target\n ProxyJump jump0\n");
    for index in 0..1000 {
        source.push_str(&format!("Host jump{index}\n ProxyJump jump{}\n", index + 1));
    }
    // Resolving this final alias must never be necessary to enforce four hops.
    source.push_str("Host jump1000\n Port invalid\n");
    let error = resolve_text(&source, "user@target").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("四台 ProxyJump"));

    let exact_limit = resolve_text(
        "Host target\n ProxyJump jump1,jump2,jump3,jump4\n",
        "user@target",
    )
    .unwrap();
    assert_eq!(exact_limit.jumps.len(), 4);
    assert!(
        resolve_text(
            "Host target\n ProxyJump jump1,jump2,jump3,jump4,jump5\n",
            "user@target",
        )
        .is_err()
    );
}

#[test]
fn resolves_only_matching_hosts_and_uses_the_first_value() {
    let source = "Host unused\n Port invalid\n\
        Host db-? !db-x\n User worker\n HostName %h.example\n\
        Match exec ignored\n Port 1234\n\
        Host *\n User fallback\n Port 2200\n";
    let relay = resolve_text(source, "db-Y").unwrap().relay;
    assert_eq!(relay.user, "worker");
    assert_eq!(relay.host, "db-Y.example");
    assert_eq!(relay.port, 2200);
    assert_eq!(resolve_text(source, "DB-x").unwrap().relay.user, "fallback");
    assert!(resolve_text(source, "unused").is_err());
}

#[test]
fn host_paths_override_defaults_and_relay_flags_do_not_replace_jump_paths() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config");
    fs::write(
        &path,
        "Host office\n HostName relay.example\n User alice\n Port 2222\n IdentityFile office-key\n UserKnownHostsFile office-hosts\n ProxyJump bob@gateway:22,user@[::1]:2022\n\
         Host gateway\n HostName jump.example\n User fallback\n Port 2200\n IdentityFile jump-key\n",
    ).unwrap();
    let defaults = AppConfig {
        identity: Some("global-key".into()),
        known_hosts: Some("global-hosts".into()),
        retry: ssh_proxy_core::Retry::Off,
        ..AppConfig::default()
    };
    let rules = load(&path).unwrap();
    let target = || Destination::parse("office").unwrap();
    let config = connection(&rules, target(), &defaults, None, None).unwrap();
    assert_eq!(config.retry, defaults.retry);
    assert_eq!(config.relay.port, 2222);
    assert_eq!(config.relay.user, "alice");
    assert_eq!(config.relay.identities, vec![PathBuf::from("office-key")]);
    assert!(!config.relay.explicit_identity);
    assert_eq!(
        config.relay.known_hosts,
        vec![PathBuf::from("office-hosts")]
    );
    let config = connection(
        &rules,
        target(),
        &defaults,
        Some(Path::new("~/relay-key")),
        Some(Path::new("relay-hosts")),
    )
    .unwrap();
    assert_eq!(
        config.relay.identities,
        vec![expand_home(Path::new("~/relay-key"))]
    );
    assert!(config.relay.explicit_identity);
    assert_eq!(config.relay.known_hosts, vec![PathBuf::from("relay-hosts")]);
    assert_eq!(config.jumps.len(), 2);
    let jump = &config.jumps[0];
    assert_eq!(jump.host, "jump.example");
    assert_eq!(jump.user, "bob");
    assert_eq!(jump.port, 22);
    assert_eq!(jump.identities, vec![PathBuf::from("jump-key")]);
    assert_eq!(jump.known_hosts, vec![PathBuf::from("global-hosts")]);
    assert_eq!(config.jumps[1].host, "::1");
    assert_eq!(config.jumps[1].port, 2022);
    assert_eq!(
        config.jumps[1].identities,
        vec![PathBuf::from("global-key")]
    );
}

#[test]
fn reads_nested_includes_in_scope_again_after_edits() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config");
    let key_file = directory.path().join("keys");
    let target = || {
        connection(
            &load(&path).unwrap(),
            Destination::parse("alice@office").unwrap(),
            &AppConfig::default(),
            None,
            None,
        )
        .unwrap()
        .relay
    };
    assert_eq!(target().host, "office");
    fs::create_dir(directory.path().join("config.d")).unwrap();
    fs::write(
        directory.path().join("config.d/office.conf"),
        "Host office\n Include keys\n",
    )
    .unwrap();
    fs::write(
        &path,
        "Host ignored\n Include keys\n Host *\n Include config.d/*.conf\n Port 2222\n",
    )
    .unwrap();
    fs::write(&key_file, "IdentityFile key-a\nHost other\n Port 1\n").unwrap();
    assert_eq!(target().identities, vec![PathBuf::from("key-a")]);
    assert_eq!(target().port, 2222);
    fs::write(&key_file, "IdentityFile key-b\n").unwrap();
    assert_eq!(target().identities, vec![PathBuf::from("key-b")]);
    fs::write(&key_file, "Include config\n").unwrap();
    assert!(load(&path).is_err());
}

#[test]
fn rejects_directory_configs_and_accepts_regular_symlink_includes() {
    let directory = tempfile::tempdir().unwrap();
    assert!(load(directory.path()).is_err());
    #[cfg(unix)]
    {
        let child = directory.path().join("child");
        fs::write(&child, "Host office\n HostName relay.example\n").unwrap();
        std::os::unix::fs::symlink(&child, directory.path().join("link")).unwrap();
        let config = directory.path().join("config");
        fs::write(&config, "Include link\n").unwrap();
        let resolved = connection(
            &load(&config).unwrap(),
            Destination::parse("alice@office").unwrap(),
            &AppConfig::default(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(resolved.relay.host, "relay.example");
    }
}

#[test]
fn lists_concrete_ssh_hosts_with_includes_wildcards_and_dedup() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config");
    let included = directory.path().join("work.conf");
    fs::write(
        &included,
        r#"
Host work-db Work-DB *.internal !bad
 HostName %h.corp.example
 User dbadmin
 Port 2202
 ProxyJump bastion
"#,
    )
    .unwrap();
    fs::write(
        &path,
        r#"
Include work.conf

Host office
 HostName 10.0.0.8
 User alice
 Port 2222
 ProxyJump none

Match host ignored-match
 HostName should-not-appear.example

Host *
 User fallback
"#,
    )
    .unwrap();

    let rules = load(&path).unwrap();
    let hosts = list_hosts_from_rules(&rules).unwrap();
    assert_eq!(
        hosts,
        vec![
            SshHostEntry {
                alias: "work-db".into(),
                hostname: Some("work-db.corp.example".into()),
                user: Some("dbadmin".into()),
                port: Some(2202),
                proxy_jump: Some("bastion".into()),
            },
            SshHostEntry {
                alias: "office".into(),
                hostname: Some("10.0.0.8".into()),
                user: Some("alice".into()),
                port: Some(2222),
                proxy_jump: None,
            },
        ]
    );
}

#[test]
fn host_listing_bounds_alias_count_matching_work_and_response_expansion() {
    let aliases = |count: usize| (0..count).map(|index| format!("host{index}")).collect();
    let rules = [Rule::Host(aliases(1025))];
    assert!(
        list_hosts_from_rules(&rules)
            .unwrap_err()
            .to_string()
            .contains("数量")
    );

    let rules = [
        Rule::Host(aliases(1024)),
        Rule::Host(vec!["*.example.invalid".into(); 10_000]),
    ];
    assert!(
        list_hosts_from_rules(&rules)
            .unwrap_err()
            .to_string()
            .contains("匹配工作")
    );

    let rules = [
        Rule::Host(aliases(512)),
        Rule::Option("proxyjump".into(), vec!["x".repeat(8192)]),
    ];
    assert!(
        list_hosts_from_rules(&rules)
            .unwrap_err()
            .to_string()
            .contains("1 MiB")
    );
}

#[test]
fn host_listing_skips_includes_in_unsupported_match_blocks() {
    let rules = vec![
        Rule::SkipMatch,
        Rule::Include(vec![Rule::Host(vec!["ignored".into()])]),
        Rule::Host(vec!["office".into()]),
        Rule::Option("user".into(), vec!["alice".into()]),
        Rule::Include(vec![Rule::Host(vec!["work".into()])]),
    ];
    let hosts = list_hosts_from_rules(&rules).unwrap();
    assert_eq!(
        hosts
            .iter()
            .map(|host| host.alias.as_str())
            .collect::<Vec<_>>(),
        ["office", "work"]
    );
    assert_eq!(hosts[0].user.as_deref(), Some("alice"));
}

#[test]
fn host_listing_bounds_alias_count_matching_work_and_shared_output() {
    let too_many = vec![Rule::Host((0..1025).map(|i| format!("host{i}")).collect())];
    assert!(
        list_hosts_from_rules(&too_many)
            .unwrap_err()
            .to_string()
            .contains("1024")
    );

    // Many wildcard patterns fit in the parser's 1 MiB byte budget, but
    // evaluating them for every alias must not lead to quadratic work.
    let mut patterns = (0..100).map(|i| format!("host{i}")).collect::<Vec<_>>();
    patterns.extend((0..20_000).map(|_| "*.internal".into()));
    let costly = vec![Rule::Host(patterns)];
    assert!(
        list_hosts_from_rules(&costly)
            .unwrap_err()
            .to_string()
            .contains("工作量")
    );

    // A large shared option must be bounded before being copied per alias.
    let amplified = vec![
        Rule::Host((0..100).map(|i| format!("host{i}")).collect()),
        Rule::Option("proxyjump".into(), vec!["jump,".repeat(10_000)]),
    ];
    assert!(
        list_hosts_from_rules(&amplified)
            .unwrap_err()
            .to_string()
            .contains("输出")
    );
}
