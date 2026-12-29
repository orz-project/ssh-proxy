use crate::credentials::*;
use crate::{AuthMode, Endpoint};
use std::sync::Arc;
use zeroize::Zeroizing;

fn endpoint() -> Endpoint {
    Endpoint {
        host: "relay.example".into(),
        user: "alice".into(),
        auth: AuthMode::Password,
        ..Default::default()
    }
}

#[test]
fn passwords_are_isolated_by_task_host_port_and_user() {
    let cache = PasswordCache::default();
    let endpoint = endpoint();
    cache.remember(&endpoint, Zeroizing::new("secret".into()));
    assert_eq!(cache.get(&endpoint).unwrap().as_str(), "secret");
    assert!(PasswordCache::default().get(&endpoint).is_none());
    for other in [
        Endpoint {
            host: "jump.example".into(),
            ..endpoint.clone()
        },
        Endpoint {
            port: 2222,
            ..endpoint.clone()
        },
        Endpoint {
            user: "bob".into(),
            ..endpoint.clone()
        },
    ] {
        assert!(cache.get(&other).is_none());
    }
    cache.forget(&endpoint);
    assert!(cache.get(&endpoint).is_none());
}

#[test]
fn automatic_authentication_does_not_opt_in_to_password_storage() {
    let cache = PasswordCache::default();
    let mut endpoint = endpoint();
    endpoint.auth = AuthMode::Auto;
    cache.remember(&endpoint, Zeroizing::new("secret".into()));
    endpoint.auth = AuthMode::Password;
    assert!(cache.get(&endpoint).is_none());
    cache.remember(&endpoint, Zeroizing::new("secret".into()));
    endpoint.auth = AuthMode::Auto;
    assert!(cache.get(&endpoint).is_none());
}

#[test]
fn completion_guard_clears_passwords_even_with_surviving_contexts() {
    let cache = Arc::new(PasswordCache::default());
    let surviving = cache.clone();
    let guard = cache.clear_on_drop();
    cache.remember(&endpoint(), Zeroizing::new("secret".into()));
    drop(guard);
    assert!(surviving.get(&endpoint()).is_none());
}
