use crate::Action;
use crate::config::*;

#[test]
fn explicit_identity_cannot_be_bypassed_with_password_or_default_keys() {
    let mut config = Config::default();
    config.relay.host = "relay.example".into();
    config.relay.user = "test".into();
    config.relay.explicit_identity = true;
    assert_eq!(
        validate(&config, &Action::AgentCheck).unwrap_err().code,
        "INVALID_IDENTITY"
    );
    config.relay.identities = vec!["explicit-key".into()];
    config.relay.auth = AuthMode::Password;
    assert_eq!(
        validate(&config, &Action::AgentCheck).unwrap_err().code,
        "INVALID_IDENTITY"
    );
    config.relay.auth = AuthMode::Auto;
    validate(&config, &Action::AgentCheck).unwrap();
}

#[test]
fn retry_options_round_trip_as_keywords_or_integers() {
    for (text, expected) in [
        ("on", serde_json::json!("on")),
        ("off", serde_json::json!("off")),
        ("0", serde_json::json!(0)),
        ("1", serde_json::json!(1)),
        ("7", serde_json::json!(7)),
    ] {
        let retry = text.parse::<Retry>().unwrap();
        assert_eq!(serde_json::to_value(retry).unwrap(), expected);
        assert_eq!(serde_json::from_value::<Retry>(expected).unwrap(), retry);
    }
    for (text, expected) in [
        ("auto", serde_json::json!("auto")),
        ("90", serde_json::json!(90)),
    ] {
        let delay = text.parse::<RetryDelay>().unwrap();
        assert_eq!(serde_json::to_value(delay).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<RetryDelay>(expected).unwrap(),
            delay
        );
    }
    for invalid in [
        "-1",
        "1.5",
        "true",
        "4294967296",
        r#""1""#,
        r#"{"on":null}"#,
        r#"{"auto":null}"#,
    ] {
        assert!(invalid.parse::<Retry>().is_err());
        assert!(invalid.parse::<RetryDelay>().is_err());
        assert!(serde_json::from_str::<Retry>(invalid).is_err());
        assert!(serde_json::from_str::<RetryDelay>(invalid).is_err());
    }
    assert!("0".parse::<RetryDelay>().is_err());
    assert!(serde_json::from_str::<RetryDelay>("0").is_err());
}
