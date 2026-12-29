use crate::locale::*;

fn from(values: &[(&str, &str)], fallback: Language) -> Language {
    detect(
        |name| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        },
        fallback,
    )
}

#[test]
fn explicit_language_overrides_the_system_locale() {
    for value in ["zh", "ZH", "zh_CN.UTF-8", "zh-Hans", " zh_TW "] {
        assert_eq!(
            from(
                &[("SSH_PROXY_LANG", value), ("LC_ALL", "en_US.UTF-8")],
                Language::English
            ),
            Language::Chinese,
            "{value}"
        );
    }
    for value in ["en", "EN", "en_US.UTF-8", "en-GB", " en "] {
        assert_eq!(
            from(
                &[("SSH_PROXY_LANG", value), ("LC_ALL", "zh_CN.UTF-8")],
                Language::Chinese
            ),
            Language::English,
            "{value}"
        );
    }
}

#[test]
fn auto_and_invalid_overrides_use_the_system_locale() {
    for value in [
        "auto", "AUTO", "", " ", "fr", "chinese", "english", "zhuang",
    ] {
        assert_eq!(
            from(
                &[("SSH_PROXY_LANG", value), ("LANG", "zh_CN.UTF-8")],
                Language::English
            ),
            Language::Chinese,
            "{value}"
        );
    }
}

#[test]
fn locale_precedence_matches_message_locale_environment_variables() {
    assert_eq!(
        from(
            &[
                ("LC_ALL", "C"),
                ("LC_MESSAGES", "zh_CN.UTF-8"),
                ("LANG", "zh_TW.UTF-8")
            ],
            Language::Chinese
        ),
        Language::English
    );
    assert_eq!(
        from(
            &[
                ("LC_ALL", ""),
                ("LC_MESSAGES", "zh_CN.UTF-8"),
                ("LANG", "en_US.UTF-8")
            ],
            Language::English
        ),
        Language::Chinese
    );
    assert_eq!(
        from(
            &[("LC_ALL", " "), ("LC_MESSAGES", ""), ("LANG", "zh-HK")],
            Language::English
        ),
        Language::Chinese
    );
}

#[test]
fn all_chinese_locale_forms_select_chinese() {
    for value in [
        "zh",
        "zh_CN.UTF-8",
        "zh_TW",
        "zh-Hans-CN",
        "ZH-hant",
        "zh@variant",
    ] {
        assert_eq!(
            from(&[("LANG", value)], Language::English),
            Language::Chinese,
            "{value}"
        );
    }
}

#[test]
fn other_locales_select_english_instead_of_the_platform_fallback() {
    for value in [
        "C",
        "C.UTF-8",
        "POSIX",
        "en_US.UTF-8",
        "fr_FR.UTF-8",
        "zhuang",
        "unknown",
    ] {
        assert_eq!(
            from(&[("LANG", value)], Language::Chinese),
            Language::English,
            "{value}"
        );
    }
}

#[test]
fn absent_and_empty_locales_use_the_platform_fallback() {
    for fallback in [Language::English, Language::Chinese] {
        assert_eq!(from(&[], fallback), fallback);
        assert_eq!(
            from(
                &[
                    ("SSH_PROXY_LANG", "auto"),
                    ("LC_ALL", ""),
                    ("LC_MESSAGES", " "),
                    ("LANG", "")
                ],
                fallback
            ),
            fallback
        );
    }
}
