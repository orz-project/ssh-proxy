//! Native bilingual diagnostics that keep user-controlled paths, hosts, and remote messages verbatim.

use crate::presentation::Language;
use std::{fmt, io};

/// A human-readable diagnostic carrying both simplified Chinese and English text.
///
/// Protocol payloads, JSON fields, and WebUI views keep the Chinese representation
/// via [`Display`] or [`LocalizedText::chinese`]; CLI output selects the active language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalizedText {
    zh: String,
    en: String,
}

impl LocalizedText {
    /// Generates both representations from one embedded catalog key.
    pub fn key(key: &str) -> Self {
        Self::bilingual(Language::Chinese.text(key), Language::English.text(key))
    }

    /// Generates both representations while preserving interpolation values.
    pub fn message(key: &str, args: &[(&str, String)]) -> Self {
        Self::bilingual(
            Language::Chinese.message(key, args),
            Language::English.message(key, args),
        )
    }

    /// Wraps a localized diagnostic in a catalog message without flattening
    /// the inner text to either language. Its contents are interpolated once.
    pub fn wrap(key: &str, parameter: &str, inner: Self) -> Self {
        Self {
            zh: Language::Chinese.message(key, &[(parameter, inner.zh)]),
            en: Language::English.message(key, &[(parameter, inner.en)]),
        }
    }

    pub fn bilingual(zh: impl Into<String>, en: impl Into<String>) -> Self {
        Self {
            zh: zh.into(),
            en: en.into(),
        }
    }

    /// Wraps text that must never be translated (remote diagnostics, paths, OS errors).
    pub fn literal(raw: impl Into<String>) -> Self {
        let raw = raw.into();
        Self {
            zh: raw.clone(),
            en: raw,
        }
    }

    pub fn with_prefix(zh_prefix: &str, en_prefix: &str, inner: Self) -> Self {
        Self {
            zh: format!("{zh_prefix}{}", inner.zh),
            en: format!("{en_prefix}{}", inner.en),
        }
    }

    pub fn with_path_prefix(path: impl fmt::Display, inner: Self) -> Self {
        let prefix = path.to_string();
        Self {
            zh: format!("{prefix} {}", inner.zh),
            en: format!("{prefix} {}", inner.en),
        }
    }

    pub fn with_suffix(self, suffix: &str) -> Self {
        Self {
            zh: format!("{}{suffix}", self.zh),
            en: format!("{}{suffix}", self.en),
        }
    }

    pub fn chinese(&self) -> &str {
        &self.zh
    }

    pub fn english(&self) -> &str {
        &self.en
    }

    pub fn select(&self, language: Language) -> &str {
        match language {
            Language::Chinese => &self.zh,
            Language::English => &self.en,
        }
    }

    pub fn into_parts(self) -> (String, String) {
        (self.zh, self.en)
    }
}

impl fmt::Display for LocalizedText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.zh)
    }
}

/// An `io::Error` payload preserving structured Chinese and English diagnostics.
#[derive(Debug)]
pub struct LocalizedError {
    text: LocalizedText,
}

impl LocalizedError {
    pub fn into_io(kind: io::ErrorKind, text: LocalizedText) -> io::Error {
        io::Error::new(kind, Self { text })
    }

    pub fn invalid_data(zh: impl Into<String>, en: impl Into<String>) -> io::Error {
        Self::into_io(io::ErrorKind::InvalidData, LocalizedText::bilingual(zh, en))
    }

    pub fn invalid_data_text(text: LocalizedText) -> io::Error {
        Self::into_io(io::ErrorKind::InvalidData, text)
    }

    pub fn invalid_input(zh: impl Into<String>, en: impl Into<String>) -> io::Error {
        Self::into_io(
            io::ErrorKind::InvalidInput,
            LocalizedText::bilingual(zh, en),
        )
    }

    pub fn permission_denied(zh: impl Into<String>, en: impl Into<String>) -> io::Error {
        Self::into_io(
            io::ErrorKind::PermissionDenied,
            LocalizedText::bilingual(zh, en),
        )
    }

    pub fn timed_out(zh: impl Into<String>, en: impl Into<String>) -> io::Error {
        Self::into_io(io::ErrorKind::TimedOut, LocalizedText::bilingual(zh, en))
    }

    pub fn other(zh: impl Into<String>, en: impl Into<String>) -> io::Error {
        Self::into_io(io::ErrorKind::Other, LocalizedText::bilingual(zh, en))
    }

    pub fn text(&self) -> &LocalizedText {
        &self.text
    }
}

impl fmt::Display for LocalizedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.text.chinese())
    }
}

impl std::error::Error for LocalizedError {}

/// Extracts bilingual text from an `io::Error`, leaving non-localized OS errors verbatim.
pub fn extract_localized_io(error: &io::Error) -> LocalizedText {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<LocalizedError>())
        .map(|localized| localized.text().clone())
        .unwrap_or_else(|| LocalizedText::literal(error.to_string()))
}
