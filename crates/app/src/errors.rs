//! Unified error mapping, localized summaries, actionable hints, and exit codes.

mod catalog;

pub use catalog::{error_hint_code_in, error_summary_code_in};

use crate::{diagnostic::LocalizedText, presentation::Language};
use serde::Serialize;
use ssh_proxy_core::CoreError;
use std::fmt;

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_SIGINT: i32 = 130;
pub const EXIT_SIGTERM: i32 = 143;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct EnglishError {
    summary: Option<String>,
    detail: Option<String>,
    hint: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct AppError {
    pub code: String,
    pub summary: String,
    pub detail: String,
    pub hint: Option<String>,
    pub exit_code: i32,
    #[serde(skip)]
    english: Option<Box<EnglishError>>,
}

impl AppError {
    pub fn from_core(error: &CoreError) -> Self {
        Self {
            code: error.code.clone(),
            summary: error_summary(error).into(),
            detail: error.safe_message.clone(),
            hint: error_hint(error).map(str::to_owned),
            exit_code: if matches!(
                error.code.as_str(),
                "CANCELLED" | "REMOTE_STOPPED" | "RECLAIMED"
            ) {
                EXIT_OK
            } else if error.category == "configuration" && error.operation == "validate" {
                EXIT_USAGE
            } else {
                EXIT_FAILED
            },
            english: Some(Box::new(EnglishError {
                summary: Some(error_summary_in(error, Language::English).into()),
                detail: None,
                hint: error_hint_in(error, Language::English).map(str::to_owned),
            })),
        }
    }

    pub fn invalid(code: impl Into<String>, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            code: code.into(),
            summary: message.clone(),
            detail: message,
            hint: None,
            exit_code: EXIT_USAGE,
            english: None,
        }
    }

    pub fn localized_invalid(code: impl Into<String>, text: LocalizedText) -> Self {
        let (zh, en) = text.into_parts();
        Self {
            code: code.into(),
            summary: zh.clone(),
            detail: zh,
            hint: None,
            exit_code: EXIT_USAGE,
            english: Some(Box::new(EnglishError {
                summary: Some(en.clone()),
                detail: Some(en),
                hint: None,
            })),
        }
    }

    pub fn failed(code: impl Into<String>, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            code: code.into(),
            summary: message.clone(),
            detail: String::new(),
            hint: None,
            exit_code: EXIT_FAILED,
            english: None,
        }
    }

    pub fn localized_failed(code: impl Into<String>, text: LocalizedText) -> Self {
        let code = code.into();
        let (zh, en) = text.into_parts();
        let summary_en = error_summary_code_in(&code, Language::English);
        let summary_en =
            if summary_en == Language::English.text("app.error.summary.operation_failed") {
                en.clone()
            } else {
                summary_en.into()
            };
        Self {
            code,
            summary: zh,
            detail: String::new(),
            hint: None,
            exit_code: EXIT_FAILED,
            english: Some(Box::new(EnglishError {
                summary: Some(summary_en),
                detail: Some(en),
                hint: None,
            })),
        }
    }

    pub fn summary_in(&self, language: Language) -> &str {
        match language {
            Language::Chinese => &self.summary,
            Language::English => self
                .english
                .as_deref()
                .and_then(|en| en.summary.as_deref())
                .unwrap_or_else(|| {
                    let mapped = error_summary_code_in(&self.code, Language::English);
                    if mapped == Language::English.text("app.error.summary.operation_failed")
                        && self.summary != error_summary_code_in(&self.code, Language::Chinese)
                    {
                        &self.summary
                    } else {
                        mapped
                    }
                }),
        }
    }

    pub fn detail_in(&self, language: Language) -> &str {
        match language {
            Language::Chinese => &self.detail,
            Language::English => self
                .english
                .as_deref()
                .and_then(|en| en.detail.as_deref())
                .unwrap_or(&self.detail),
        }
    }

    pub fn hint_in(&self, language: Language) -> Option<&str> {
        match language {
            Language::Chinese => self.hint.as_deref(),
            Language::English => self
                .english
                .as_deref()
                .and_then(|en| en.hint.as_deref())
                .or_else(|| error_hint_code_in(&self.code, Language::English))
                .or(self.hint.as_deref()),
        }
    }

    /// Compact single-line representation for WebUI task errors and logs.
    pub fn compact(&self) -> String {
        format!("{} ({})", self.summary, self.code)
    }

    /// Full diagnostic representation for CLI stderr.
    pub fn formatted(&self) -> String {
        if self.detail.is_empty() || self.detail == self.summary {
            format!("{} [{}]", self.summary, self.code)
        } else {
            format!("{}（{}）[{}]", self.summary, self.detail, self.code)
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.formatted())
    }
}

impl std::error::Error for AppError {}

pub fn error_summary(error: &CoreError) -> &'static str {
    error_summary_in(error, Language::Chinese)
}

pub fn error_summary_in(error: &CoreError, language: Language) -> &'static str {
    error_summary_code_in(&error.code, language)
}

/// Optional actionable guidance shown to human CLI users.
pub fn error_hint(error: &CoreError) -> Option<&'static str> {
    error_hint_in(error, Language::Chinese)
}

pub fn error_hint_in(error: &CoreError, language: Language) -> Option<&'static str> {
    error_hint_code_in(&error.code, language)
}

pub fn format_error(error: &CoreError) -> String {
    AppError::from_core(error).formatted()
}
