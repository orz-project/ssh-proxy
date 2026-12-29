use crate::diagnostic::*;
use crate::presentation::Language;
use std::io;

#[test]
fn localized_error_round_trips_through_io_error() {
    let error = LocalizedError::invalid_data(
        "配置必须是 JSON 对象",
        "Configuration must be a JSON object",
    );
    assert_eq!(error.to_string(), "配置必须是 JSON 对象");
    let text = extract_localized_io(&error);
    assert_eq!(text.select(Language::Chinese), "配置必须是 JSON 对象");
    assert_eq!(
        text.select(Language::English),
        "Configuration must be a JSON object"
    );
}

#[test]
fn plain_io_error_stays_literal_in_both_languages() {
    let error = io::Error::new(io::ErrorKind::NotFound, "找不到 /tmp/中文路径");
    let text = extract_localized_io(&error);
    assert_eq!(text.select(Language::Chinese), "找不到 /tmp/中文路径");
    assert_eq!(text.select(Language::English), "找不到 /tmp/中文路径");
}

#[test]
fn prefixes_and_suffixes_preserve_literal_context() {
    let base = LocalizedText::bilingual("日志等级无效", "Invalid log level")
        .with_suffix(" at line 1 column 19");
    let prefixed = LocalizedText::with_path_prefix("/tmp/配置.json", base);
    assert_eq!(
        prefixed.select(Language::Chinese),
        "/tmp/配置.json 日志等级无效 at line 1 column 19"
    );
    assert_eq!(
        prefixed.select(Language::English),
        "/tmp/配置.json Invalid log level at line 1 column 19"
    );
}
