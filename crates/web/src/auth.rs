use axum::{
    extract::Request,
    http::{HeaderMap, HeaderValue, header, uri::Authority},
    middleware::Next,
    response::Response,
};
use ssh_proxy_app::diagnostic::LocalizedText;
use std::collections::VecDeque;
use subtle::ConstantTimeEq;
use tokio::sync::watch;

pub const MAX_SESSIONS: usize = 16;

/// Constant-time, multi-tab session store bounded by an LRU capacity.
pub struct SessionPool {
    bootstrap_capability: Option<String>,
    sessions: VecDeque<String>,
    changes: watch::Sender<()>,
}

impl SessionPool {
    pub fn new(bootstrap_capability: Option<String>) -> Self {
        Self {
            bootstrap_capability,
            sessions: VecDeque::with_capacity(MAX_SESSIONS),
            changes: watch::channel(()).0,
        }
    }

    pub fn exchange(&mut self, capability: &str, token: String) -> bool {
        if !is_valid_token(&token) {
            return false;
        }
        let Some(expected) = self.bootstrap_capability.as_deref() else {
            return false;
        };
        if !ct_eq_str(expected, capability) {
            return false;
        }
        if let Some(pos) = self
            .sessions
            .iter()
            .position(|existing| ct_eq_str(existing, &token))
        {
            if let Some(existing) = self.sessions.remove(pos) {
                self.sessions.push_back(existing);
            }
            return true;
        }
        if self.sessions.len() >= MAX_SESSIONS {
            self.sessions.pop_front();
        }
        self.sessions.push_back(token);
        self.changes.send_replace(());
        true
    }

    pub fn verify_bearer(&mut self, header_value: Option<&str>) -> bool {
        let Some(index) = self.bearer_index(header_value) else {
            return false;
        };
        if let Some(token) = self.sessions.remove(index) {
            self.sessions.push_back(token);
        }
        true
    }

    /// Checks an existing stream without refreshing its LRU position.
    pub(crate) fn contains_bearer(&self, header_value: Option<&str>) -> bool {
        self.bearer_index(header_value).is_some()
    }

    pub(crate) fn subscribe_changes(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }

    fn bearer_index(&self, header_value: Option<&str>) -> Option<usize> {
        let provided = header_value.and_then(|value| value.strip_prefix("Bearer "))?;
        if !is_valid_token(provided) {
            return None;
        }
        let mut matched = None;
        for (index, candidate) in self.sessions.iter().enumerate() {
            if ct_eq_str(candidate, provided) {
                matched = Some(index);
            }
        }
        matched
    }
}

fn ct_eq_str(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

pub fn is_valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn new_session_token() -> Result<String, LocalizedText> {
    let mut token = [0_u8; 32];
    getrandom::fill(&mut token).map_err(|_| LocalizedText::key("web.cli.session_key_error"))?;
    Ok(hex::encode(token))
}

pub fn trusted_browser_request(
    headers: &HeaderMap,
    port: u16,
    unsafe_mode: bool,
    origin_is_required: bool,
) -> bool {
    let Some(authority) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Authority>().ok())
    else {
        return false;
    };
    let host = authority.host();
    if authority.as_str().contains('@') || host.is_empty() {
        return false;
    }
    if !unsafe_mode {
        if authority.port_u16().unwrap_or(80) != port {
            return false;
        }
        if !matches!(host, "127.0.0.1" | "[::1]") && !host.eq_ignore_ascii_case("localhost") {
            return false;
        }
    }
    match headers.get(header::ORIGIN) {
        Some(origin) => {
            let bytes = origin.as_bytes();
            let matches_http = bytes.eq_ignore_ascii_case(format!("http://{authority}").as_bytes());
            let matches_https = unsafe_mode
                && bytes.eq_ignore_ascii_case(format!("https://{authority}").as_bytes());
            matches_http || matches_https
        }
        None => !origin_is_required,
    }
}

pub async fn add_security_headers(request: Request, next: Next) -> Response {
    let private_response = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if private_response {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}
