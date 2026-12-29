//! Process-local language selection for terminal output only.

pub use ssh_proxy_app::presentation::Language;
use std::sync::OnceLock;

pub fn language() -> Language {
    static LANGUAGE: OnceLock<Language> = OnceLock::new();
    *LANGUAGE.get_or_init(|| detect(|name| std::env::var(name).ok(), platform_language()))
}

pub(crate) fn detect(
    mut environment: impl FnMut(&str) -> Option<String>,
    fallback: Language,
) -> Language {
    if let Some(value) = environment("SSH_PROXY_LANG")
        && let Some(language) = explicit_language(&value)
    {
        return language;
    }
    for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(value) = environment(name)
            && !value.trim().is_empty()
        {
            return if locale_tag(&value).eq_ignore_ascii_case("zh") {
                Language::Chinese
            } else {
                Language::English
            };
        }
    }
    fallback
}

fn locale_tag(value: &str) -> &str {
    value
        .trim()
        .split(['_', '-', '.', '@'])
        .next()
        .unwrap_or_default()
}

fn explicit_language(value: &str) -> Option<Language> {
    let tag = locale_tag(value);
    if tag.eq_ignore_ascii_case("zh") {
        Some(Language::Chinese)
    } else if tag.eq_ignore_ascii_case("en") {
        Some(Language::English)
    } else {
        None
    }
}

#[cfg(windows)]
fn platform_language() -> Language {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[link_name = "GetUserDefaultUILanguage"]
        fn get_user_default_ui_language() -> u16;
    }
    // This OS query takes no pointers and always returns a language identifier.
    let identifier = unsafe { get_user_default_ui_language() };
    if identifier & 0x03ff == 0x04 {
        Language::Chinese
    } else {
        Language::English
    }
}

#[cfg(not(windows))]
fn platform_language() -> Language {
    Language::English
}
