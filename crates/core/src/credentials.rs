//! Task-local, runtime-only passwords. Never part of configuration or events.

use crate::{AuthMode, Endpoint};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;

type EndpointKey = (String, u16, String);

#[derive(Default)]
pub(crate) struct PasswordCache {
    entries: Mutex<HashMap<EndpointKey, Zeroizing<String>>>,
}

impl PasswordCache {
    fn key(endpoint: &Endpoint) -> EndpointKey {
        (endpoint.host.clone(), endpoint.port, endpoint.user.clone())
    }

    pub(crate) fn get(&self, endpoint: &Endpoint) -> Option<Zeroizing<String>> {
        if endpoint.auth != AuthMode::Password {
            return None;
        }
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&Self::key(endpoint))
            .cloned()
    }

    pub(crate) fn remember(&self, endpoint: &Endpoint, password: Zeroizing<String>) {
        if endpoint.auth == AuthMode::Password {
            self.entries
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(Self::key(endpoint), password);
        }
    }

    pub(crate) fn forget(&self, endpoint: &Endpoint) {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&Self::key(endpoint));
    }

    pub(crate) fn clear_on_drop(self: &Arc<Self>) -> PasswordCacheGuard {
        PasswordCacheGuard(self.clone())
    }
}

pub(crate) struct PasswordCacheGuard(Arc<PasswordCache>);

impl Drop for PasswordCacheGuard {
    fn drop(&mut self) {
        self.0
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }
}
