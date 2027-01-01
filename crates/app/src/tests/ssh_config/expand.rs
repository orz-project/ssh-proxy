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

#[test]
fn connect_timeout_accepts_openssh_time_units_and_compounds() {
    for (input, seconds) in [
        ("30", 30),
        ("30s", 30),
        ("30S", 30),
        ("1m", 60),
        ("1M30s", 90),
        ("1m30", 90),
        ("1m2m", 180),
        ("1s1m", 61),
        ("1h30m", 5400),
        ("1H2m3S", 3723),
        ("1d", 86400),
        ("1D1h", 90000),
        ("1w", 604800),
        ("1W1d", 691200),
        ("0", 0),
        ("0s", 0),
        ("300s", 300),
        ("301s", 301),
        ("18446744073709551615", u64::MAX),
    ] {
        assert_eq!(parse_connect_timeout(input).unwrap(), seconds, "{input}");
    }
}

#[test]
fn connect_timeout_rejects_invalid_syntax_and_overflow() {
    for input in [
        "",
        "s",
        "-1",
        "+1",
        "1y",
        "1ms",
        "1s2x",
        "1 m",
        " 1m",
        "1m ",
        "1m-1s",
        "1.5m",
        "秒",
        "18446744073709551616",
        "18446744073709551615m",
        "18446744073709551615m1s",
        "1m18446744073709551615s",
    ] {
        let error = parse_connect_timeout(input).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{input}");
        assert!(error.to_string().contains("ConnectTimeout"), "{input}");
    }
}
