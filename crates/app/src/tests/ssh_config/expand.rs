use crate::ssh_config::expand::*;
use ssh_proxy_core::Endpoint;
use std::{io, path::PathBuf};

#[test]
fn hostname_expands_before_path_tokens_and_preserves_literals() {
    let relay = Endpoint {
        host: "db.example".into(),
        user: "alice".into(),
        port: 22,
        ..Endpoint::default()
    };
    assert_eq!(expand_hostname("%h.example", "db").unwrap(), "db.example");
    assert_eq!(
        expand_hostname("%%h.example", "literal").unwrap(),
        "%h.example"
    );
    assert_eq!(
        expand_hostname("2001:db8::1", "ipv6").unwrap(),
        "2001:db8::1"
    );
    assert_eq!(
        expand_hostname("fe80::1%eth0", "scoped").unwrap(),
        "fe80::1%eth0"
    );
    assert_eq!(
        expand("%n-%h-%r-%p", "db", &relay).unwrap(),
        PathBuf::from("db-db.example-alice-22")
    );
    assert_eq!(
        expand_hostname(&"%h".repeat(127), "db").unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn destination_parsing_validates_brackets_and_ports() {
    let parsed = Destination::parse("alice@[::1]:2222").unwrap();
    assert_eq!(parsed.user, Some("alice"));
    assert_eq!(parsed.host, "::1");
    assert_eq!(parsed.port, Some(2222));
    assert!(Destination::parse("[::1").is_err());
    assert!(Destination::parse("alice@host:0").is_err());
    assert!(Destination::parse("@host").is_err());
}
