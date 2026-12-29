use crate::presentation::Language;

/// Look up a summary without reconstructing a core error from an application error.
pub fn error_summary_code_in(code: &str, language: Language) -> &'static str {
    let key = match code {
        "CANCELLED" | "AUTH_CANCELLED" => "app.error.summary.cancelled",
        "MISSING_RELAY" => "app.error.summary.missing_relay",
        "INVALID_CONFIG"
        | "TOO_MANY_JUMPS"
        | "INVALID_ENDPOINT"
        | "INVALID_IDENTITY"
        | "MISSING_KNOWN_HOSTS"
        | "INVALID_TIMEOUT"
        | "AGENT_EXPLICIT_PATH_NEEDS_FILE"
        | "INVALID_PORT"
        | "INVALID_DEVICE"
        | "INVALID_SESSION_ID"
        | "INVALID_SHA256"
        | "INVALID_HOST" => "app.error.summary.invalid_config",
        "LOCAL_BIND" | "BIND_FAILED" => "app.error.summary.local_bind",
        "PORT_CONFLICT" => "app.error.summary.port_conflict",
        "NOT_FOUND" => "app.error.summary.not_found",
        "HOST_KEY_CHANGED" | "HOST_KEY_REVOKED" | "HOST_CERTIFICATE" => {
            "app.error.summary.host_key_changed"
        }
        "HOST_KEY_UNTRUSTED" => "app.error.summary.host_key_untrusted",
        "HOST_KEY_FILE" | "HOST_KEY_FORMAT" | "HOST_KEY_LOCK" | "HOST_KEY_PERMISSIONS" => {
            "app.error.summary.host_key_file"
        }
        "AUTH_FAILED" | "KEY_DECRYPTION" | "AUTH_RESPONSE_COUNT" | "AUTH_PROMPT_LIMIT" => {
            "app.error.summary.auth_failed"
        }
        "KEY_LOAD" | "KEY_PERMISSIONS" | "KEY_REQUIRED" | "RSA_SHA2_REQUIRED" => {
            "app.error.summary.key_load"
        }
        "AUTH_TIMEOUT" => "app.error.summary.auth_timeout",
        "CONNECT_TIMEOUT" | "CONTROL_TIMEOUT" | "HEARTBEAT_TIMEOUT" | "AGENT_TIMEOUT" => {
            "app.error.summary.connect_timeout"
        }
        "AGENT_UNAVAILABLE" => "app.error.summary.agent_unavailable",
        "AGENT_EXEC" | "AGENT_START" | "AGENT_STOPPED" | "AGENT_ASSET_START" => {
            "app.error.summary.agent_exec"
        }
        "AGENT_MISSING" => "app.error.summary.agent_missing",
        "AGENT_INSTALL_DECLINED" => "app.error.summary.agent_install_declined",
        "AGENT_TARGET_UNSUPPORTED" | "AGENT_ASSET_MISSING" => {
            "app.error.summary.agent_target_unsupported"
        }
        "AGENT_RELAY_PROBE" => "app.error.summary.agent_relay_probe",
        "AGENT_PATH_TYPE" => "app.error.summary.agent_path_type",
        "AGENT_PROTOCOL" | "PROTOCOL_ERROR" => "app.error.summary.agent_protocol",
        "AGENT_HASH" | "AGENT_UPLOAD_HASH" => "app.error.summary.agent_hash",
        "SFTP_OPEN" => "app.error.summary.sftp_open",
        "SFTP_ERROR" => "app.error.summary.sftp_error",
        "SFTP_ATOMIC_RENAME" => "app.error.summary.sftp_atomic_rename",
        "REMOTE_STOPPED" => "app.error.summary.remote_stopped",
        "STOP_TIMEOUT" => "app.error.summary.stop_timeout",
        "RECLAIMED" => "app.error.summary.reclaimed",
        "RECLAIM_DENIED" => "app.error.summary.reclaim_denied",
        "LIST_LIMIT" => "app.error.summary.list_limit",
        "SSH_ALGORITHMS" => "app.error.summary.ssh_algorithms",
        "SSH_DISCONNECTED" => "app.error.summary.ssh_disconnected",
        "FORWARD_DENIED" => "app.error.summary.forward_denied",
        "FORWARD_TIMEOUT" => "app.error.summary.forward_timeout",
        "SSH_ERROR" | "IO_ERROR" => "app.error.summary.ssh_error",
        "AGENT_ERROR" => "app.error.summary.agent_error",
        "INVALID_TRANSITION" => "app.error.summary.invalid_transition",
        "CONFIG_ERROR" => "app.error.summary.config_error",
        "LOG_ERROR" => "app.error.summary.log_error",
        "WEB_ERROR" => "app.error.summary.web_error",
        "SERIALIZE_ERROR" => "app.error.summary.serialize_error",
        "OUTPUT_ERROR" => "app.error.summary.output_error",
        "SHUTTING_DOWN" => "app.error.summary.shutting_down",
        "TASK_LIMIT" => "app.error.summary.task_limit",
        "TASK_PANIC" => "app.error.summary.task_panic",
        "TASK_NOT_FOUND" => "app.error.summary.task_not_found",
        "AUTH_EXPIRED" => "app.error.summary.auth_expired",
        _ => "app.error.summary.operation_failed",
    };
    language.text(key)
}

pub fn error_hint_code_in(code: &str, language: Language) -> Option<&'static str> {
    let key = match code {
        "INVALID_IDENTITY" => "app.error.hint.invalid_identity",
        "LOCAL_BIND" | "BIND_FAILED" | "PORT_CONFLICT" => "app.error.hint.local_bind",
        "KEY_LOAD" | "KEY_REQUIRED" | "KEY_DECRYPTION" => "app.error.hint.key_load",
        "KEY_PERMISSIONS" => "app.error.hint.key_permissions",
        "HOST_KEY_CHANGED" | "HOST_KEY_REVOKED" => "app.error.hint.host_key_changed",
        "AGENT_MISSING" | "AGENT_INSTALL_DECLINED" => "app.error.hint.agent_missing",
        "AGENT_ASSET_MISSING" | "AGENT_TARGET_UNSUPPORTED" => "app.error.hint.agent_asset_missing",
        "FORWARD_DENIED" => "app.error.hint.forward_denied",
        "NOT_FOUND" => "app.error.hint.not_found",
        _ => return None,
    };
    Some(language.text(key))
}
