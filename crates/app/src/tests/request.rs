use crate::config::AppConfig;
use crate::request::*;
use ssh_proxy_core::{Action, AuthMode};

#[test]
fn operation_maps_publish_and_connect_fields() {
    let options = TaskOptions {
        relay: "relay.example".into(),
        target_host: "10.0.0.2".into(),
        target_port: Some(8080),
        local_host: "127.0.0.1".into(),
        local_port: Some(18080),
        relay_port: Some(9000),
        device: "dev".into(),
        ..Default::default()
    };
    match Operation::Publish.action(&options).unwrap() {
        Action::Publish {
            target_host,
            target_port,
            relay_port,
            device,
        } => {
            assert_eq!(target_host, "10.0.0.2");
            assert_eq!(target_port, 8080);
            assert_eq!(relay_port, 9000);
            assert_eq!(device, "dev");
        }
        _ => panic!("expected publish"),
    }
    match Operation::Connect.action(&options).unwrap() {
        Action::Connect {
            local_host,
            local_port,
            relay_port,
            device,
        } => {
            assert_eq!(local_host, "127.0.0.1");
            assert_eq!(local_port, 18080);
            assert_eq!(relay_port, 9000);
            assert_eq!(device, "dev");
        }
        _ => panic!("expected connect"),
    }
}

#[test]
fn password_auth_clears_inherited_keys() {
    let mut settings = AppConfig::default();
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("id_ed25519");
    std::fs::write(&key_path, "dummy").unwrap();
    settings.identity = Some(key_path);

    let options = TaskOptions {
        relay: "alice@127.0.0.1".into(),
        auth: AuthMode::Password,
        ..Default::default()
    };
    let resolved = options.resolve(&settings, &[], false).unwrap();
    assert_eq!(resolved.relay.auth, AuthMode::Password);
    assert!(resolved.relay.identities.is_empty());
    assert!(!resolved.relay.explicit_identity);
}

#[test]
fn rejects_missing_required_ports() {
    let options = TaskOptions::default();
    assert!(Operation::Publish.action(&options).is_err());
    assert!(Operation::Connect.action(&options).is_err());
    assert!(Operation::Kill.action(&options).is_err());
}

#[test]
fn explicit_connect_timeout_is_forwarded_to_ssh_resolution() {
    let options = TaskOptions {
        relay: "alice@127.0.0.1".into(),
        connect_timeout_secs: Some(47),
        ..Default::default()
    };
    let resolved = options.resolve(&AppConfig::default(), &[], false).unwrap();
    assert_eq!(resolved.connect_timeout_secs, 47);
}
