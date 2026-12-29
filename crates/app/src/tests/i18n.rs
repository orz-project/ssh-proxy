use crate::{
    diagnostic::LocalizedText,
    presentation::{Language, TerminalBlock, TerminalTag},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

fn placeholders(text: &str) -> BTreeSet<&str> {
    let mut names = BTreeSet::new();
    let mut remaining = text;
    while let Some((_, marker)) = remaining.split_once("%{") {
        let (name, rest) = marker
            .split_once('}')
            .unwrap_or_else(|| panic!("unterminated interpolation marker in {text:?}"));
        assert!(!name.is_empty(), "empty interpolation marker in {text:?}");
        assert!(
            name.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "invalid interpolation marker in {text:?}"
        );
        names.insert(name);
        remaining = rest;
    }
    names
}

#[test]
fn catalogs_have_matching_keys_and_interpolation_markers() {
    let backend = crate::_rust_i18n_backend();
    let messages = ["zh", "en"].map(|locale| {
        backend
            .messages_for_locale(locale)
            .unwrap()
            .into_iter()
            .collect::<BTreeMap<_, _>>()
    });
    assert!(!messages[0].is_empty());
    assert_eq!(
        messages[0].keys().collect::<Vec<_>>(),
        messages[1].keys().collect::<Vec<_>>()
    );
    for (key, chinese) in &messages[0] {
        let english = &messages[1][key];
        assert!(!chinese.is_empty(), "empty Chinese text for {key}");
        assert!(!english.is_empty(), "empty English text for {key}");
        assert_eq!(
            placeholders(chinese),
            placeholders(english),
            "interpolation mismatch for {key}"
        );
        assert_eq!(Language::Chinese.text(key), chinese.as_ref());
        assert_eq!(Language::English.text(key), english.as_ref());
    }
}

#[test]
fn flat_catalogs_have_no_duplicate_keys_across_files() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales");
    let mut keys = BTreeMap::new();
    for file in fs::read_dir(directory).unwrap() {
        let path = file.unwrap().path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("yml") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        assert!(source.lines().any(|line| line == "_version: 2"));
        for line in source.lines() {
            if line.is_empty() || line.starts_with('#') || line.starts_with(char::is_whitespace) {
                continue;
            }
            let Some(key) = line.strip_suffix(':') else {
                assert_eq!(line, "_version: 2", "catalogs use flat translation keys");
                continue;
            };
            if let Some(previous) = keys.insert(key.to_owned(), path.clone()) {
                panic!("duplicate key {key} in {previous:?} and {path:?}");
            }
        }
    }
    let embedded = crate::_rust_i18n_backend()
        .messages_for_locale("zh")
        .unwrap();
    assert_eq!(keys.len(), embedded.len());
    for (key, _) in embedded {
        assert!(keys.contains_key(key.as_ref()), "missing source key {key}");
    }
}

#[test]
fn catalog_text_is_cached_and_explicit_locales_do_not_interfere() {
    let key = "app.state.failed";
    let chinese = Language::Chinese.text(key);
    let english = Language::English.text(key);
    let global_locale = rust_i18n::locale().to_string();
    std::thread::scope(|scope| {
        for language in [Language::Chinese, Language::English] {
            scope.spawn(move || {
                let expected = match language {
                    Language::Chinese => chinese,
                    Language::English => english,
                };
                for _ in 0..1_000 {
                    let actual = language.text(key);
                    assert_eq!(actual, expected);
                    assert_eq!(actual.as_ptr(), expected.as_ptr());
                }
            });
        }
    });
    assert_eq!(rust_i18n::locale().to_string(), global_locale);
}

#[test]
fn keyed_diagnostics_interpolate_values_once_and_keep_chinese_display() {
    let text = LocalizedText::key("app.state.failed");
    assert_eq!(text.chinese(), "失败");
    assert_eq!(text.english(), "Failed");
    assert_eq!(text.to_string(), "失败");

    let host = "relay/中文/%{host}".to_owned();
    let text = LocalizedText::message("app.message.resolving_host", &[("host", host.clone())]);
    assert_eq!(text.chinese(), format!("正在解析主机 {host}"));
    assert_eq!(text.english(), format!("Resolving {host}"));
    assert_eq!(text.to_string(), text.chinese());
    assert_eq!(
        Language::English.message("app.message.resolving_host", &[]),
        "Resolving %{host}"
    );
}

#[test]
fn wrapped_catalog_diagnostics_keep_both_inner_languages_and_literal_markers() {
    let inner = LocalizedText::bilingual(
        "日志等级无效 /tmp/中文/%{error}",
        "Invalid log level /tmp/中文/%{error}",
    );
    let text = LocalizedText::wrap("app.manager.log_error", "error", inner);
    assert_eq!(
        text.chinese(),
        "无法写入日志文件 日志等级无效 /tmp/中文/%{error}"
    );
    assert_eq!(
        text.english(),
        "Cannot write the log file: Invalid log level /tmp/中文/%{error}"
    );
    assert_eq!(text.to_string(), text.chinese());
}

#[test]
fn web_startup_catalog_formats_addresses_and_errors_without_changing_values() {
    let address = "[::]:8787".to_owned();
    let url = "http://[::1]:8787/#token=literal%{url}".to_owned();
    let blocks = [Language::Chinese, Language::English].map(|language| {
        let mut block = TerminalBlock::new(TerminalTag::Info, language.text("web.cli.started"));
        block
            .kv(
                language.text("web.cli.listen_address_label"),
                address.clone(),
            )
            .kv(language.text("web.cli.console_url_label"), url.clone());
        block.finish()
    });
    assert_eq!(
        blocks[0],
        format!("[I] Web 控制台已启动\n    监听地址  {address}\n    访问地址  {url}\n")
    );
    assert_eq!(
        blocks[1],
        format!(
            "[I] Web console started\n    Listen address  {address}\n    Console URL     {url}\n"
        )
    );
    let error = "OS error /tmp/中文/%{error}".to_owned();
    let text = LocalizedText::message("web.cli.start_error", &[("error", error.clone())]);
    assert_eq!(text.chinese(), format!("无法启动 Web 控制台：{error}"));
    assert_eq!(
        text.english(),
        format!("Cannot start the Web console: {error}")
    );
}

#[test]
fn style_b_catalog_labels_are_pure_colon_free_text() {
    for language in [Language::Chinese, Language::English] {
        for key in [
            "cli.output.route",
            "cli.output.note",
            "cli.output.guidance",
            "cli.output.scope",
            "cli.output.mode",
            "cli.output.config_path",
            "cli.output.log_path",
            "cli.output.jump_auth",
            "cli.output.known_hosts",
            "cli.output.path_label",
            "cli.auth.label_address",
            "cli.auth.label_algorithm",
            "cli.auth.label_fingerprint",
            "cli.auth.label_verify",
            "cli.auth.label_relay",
            "cli.auth.label_install_path",
            "cli.auth.label_note",
            "cli.auth.label_prompt",
            "cli.parse.usage_label",
            "cli.parse.similar_argument",
            "cli.parse.similar_command",
            "cli.parse.similar_value",
            "cli.parse.valid_values",
            "cli.parse.required_arguments",
            "cli.parse.available_commands",
            "web.cli.console_url_label",
            "web.cli.listen_address_label",
        ] {
            let label = language.text(key);
            assert_eq!(label.trim(), label, "unexpected label padding for {key}");
            assert!(!label.contains([':', '：', '\n']), "formatted label {key}");
            assert!(placeholders(label).is_empty(), "value in label {key}");
        }
    }
}

#[test]
fn style_b_catalog_titles_and_guidance_leave_layout_to_terminal_blocks() {
    for language in [Language::Chinese, Language::English] {
        for key in [
            "cli.output.starting_publish",
            "cli.output.starting_connect",
            "cli.output.starting_list",
            "cli.output.starting_kill",
            "cli.output.starting_speed",
            "cli.output.starting_agent_check",
            "cli.output.starting_agent_install",
            "cli.output.runtime_parameters",
            "cli.output.speed_complete",
            "cli.output.current_config",
            "cli.output.default_config",
            "cli.output.publication_ready",
            "cli.output.connection_ready",
            "cli.output.relay_agent_installed_up_to_date",
            "cli.output.relay_agent_installed_update_available",
            "cli.output.relay_agent_not_installed",
            "cli.output.relay_agent_installed",
            "cli.output.relay_agent_updated",
            "cli.output.agent_install_hint",
            "cli.auth.host_key_title",
            "cli.auth.noninteractive_host_key_title",
            "cli.auth.agent_install_title",
            "cli.auth.noninteractive_secret_title",
            "cli.auth.noninteractive_keyboard_title",
            "cli.auth.verify_advice",
            "cli.auth.noninteractive_host_key_note",
            "cli.auth.noninteractive_agent_install_note",
            "cli.auth.noninteractive_secret_note",
            "cli.auth.noninteractive_keyboard_note",
        ] {
            let text = language.text(key);
            assert_eq!(text.trim(), text, "unexpected padding for {key}");
            assert!(
                !text.contains('\n'),
                "multiline title or guidance for {key}"
            );
            assert!(placeholders(text).is_empty(), "value in title for {key}");
        }
        let introduction = language.text("cli.console.introduction");
        assert_eq!(introduction.lines().count(), 2);
        for line in introduction.lines() {
            assert_eq!(line.trim(), line);
            assert!(!line.is_empty());
        }
    }
}

#[test]
fn transfer_catalog_templates_only_interpolate_values() {
    let args = [("bytes", "1".into()), ("elapsed_ms", "25".into())];
    assert_eq!(
        Language::Chinese.message("cli.output.transfer_one", &args),
        "1 字节，耗时 25 ms"
    );
    assert_eq!(
        Language::English.message("cli.output.transfer_one", &args),
        "1 byte in 25 ms"
    );
    assert_eq!(
        Language::English.message("cli.output.transfer_many", &args),
        "1 bytes in 25 ms"
    );
    for language in [Language::Chinese, Language::English] {
        for key in ["cli.output.transfer_one", "cli.output.transfer_many"] {
            let template = language.text(key);
            assert_eq!(template.trim(), template);
            assert_eq!(
                placeholders(template),
                BTreeSet::from(["bytes", "elapsed_ms"])
            );
        }
    }
}

#[test]
fn route_and_session_heading_templates_keep_interpolated_values_literal() {
    let relay = "relay/%{target}".to_owned();
    let target = "[::1]:8080".to_owned();
    let local = "127.0.0.1:18080".to_owned();
    let port = "9000".to_owned();
    assert_eq!(
        Language::English.message(
            "cli.output.route_publish",
            &[("relay", relay.clone()), ("target", target.clone())]
        ),
        format!("Relay {relay} → Target {target}")
    );
    assert_eq!(
        Language::Chinese.message(
            "cli.output.route_connect",
            &[("local", local.clone()), ("port", port.clone())]
        ),
        format!("本机 {local} → 代理端口 {port}")
    );
    assert_eq!(
        Language::English.message(
            "cli.output.list_publish_heading",
            &[("port", port.clone()), ("target", target.clone())]
        ),
        format!("Publish  Proxy port {port} → Target {target}")
    );
    assert_eq!(
        Language::Chinese.message(
            "cli.output.list_connect_heading",
            &[("port", port.clone()), ("local", local.clone())]
        ),
        format!("访问  代理端口 {port} → 本机 {local}")
    );
}

#[test]
fn help_templates_keep_clap_section_headings_and_positionals() {
    // Clap 4.6.10's individual subcommands/positionals/options placeholders are
    // raw lists. all-args keeps headings and separators, in that same order,
    // followed by custom headings, without creating empty sections.
    assert_eq!(
        Language::Chinese.text("cli.help.template"),
        "{before-help}{about-with-newline}\n用法：{usage}\n\n{all-args}{after-help}"
    );
    assert_eq!(
        Language::English.text("cli.help.template"),
        "{before-help}{about-with-newline}\nUsage: {usage}\n\n{all-args}{after-help}"
    );
}

#[test]
fn replaced_style_a_catalog_keys_are_removed() {
    let backend = crate::_rust_i18n_backend();
    for locale in ["zh", "en"] {
        let messages = backend
            .messages_for_locale(locale)
            .unwrap()
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        for key in [
            "cli.output.hint",
            "cli.output.hint_config",
            "cli.output.hint_log",
            "cli.output.hint_connect_timeout",
            "cli.output.hint_agent_timeout",
            "cli.auth.host_key",
            "cli.auth.agent_install",
            "cli.auth.noninteractive_agent_install",
            "cli.auth.noninteractive_host_key",
            "cli.auth.noninteractive_secret",
            "cli.auth.noninteractive_keyboard",
            "cli.parse.valid_commands",
            "cli.parse.suggested_argument",
            "cli.parse.suggested_command",
            "cli.parse.suggested_value",
            "cli.parse.context",
            "cli.parse.usage",
            "cli.parse.help_hint",
            "web.cli.listen_address",
            "web.cli.console_url",
            "cli.output.access",
            "cli.output.stop",
            "cli.output.stop_publish_instruction",
            "cli.output.connect_app_note",
            "cli.output.stop_connect_instruction",
            "cli.output.client",
            "cli.output.publish_stop_hint",
            "cli.output.connect_hint",
        ] {
            assert!(!messages.contains_key(key), "obsolete catalog key {key}");
        }
    }
}
