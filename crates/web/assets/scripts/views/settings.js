import { request } from "../api.js";
import { $, notify } from "../dom.js";

let savedSettingsSignature = null;

function syncDirtyBadge() {
    const badge = $("#settings-dirty-badge");
    if (!badge || savedSettingsSignature === null) return;
    try {
        const current = JSON.stringify(readSettings());
        badge.hidden = current === savedSettingsSignature;
    } catch {
        badge.hidden = false;
    }
}

export function updateRetryFields() {
    const count = $("#retry-count");
    const seconds = $("#retry-seconds");
    count.hidden = $("#retry").value !== "count";
    count.disabled = count.hidden;
    seconds.hidden = $("#retry-delay").value !== "seconds";
    seconds.disabled = seconds.hidden;
}

export function updateWebFields() {
    const host = $("#web-host");
    const disableAuth = $("#web-disable-auth");
    const unsafeEnabled = $("#web-unsafe").checked;
    const warning = $("#web-unsafe-warning");
    host.readOnly = !unsafeEnabled;
    host.required = unsafeEnabled;
    disableAuth.disabled = !unsafeEnabled;
    if (warning) warning.hidden = !unsafeEnabled;
    if (!unsafeEnabled) {
        host.value = "127.0.0.1";
        disableAuth.checked = false;
    }
}

export function showSettings(settings) {
    $("#log-level").value = settings.log_level;
    $("#default-known-hosts").value = settings.known_hosts ?? "";
    $("#default-identity").value = settings.identity ?? "";
    const hasCount = typeof settings.retry === "number";
    const hasSeconds = typeof settings.retry_delay === "number";
    $("#retry").value = hasCount ? "count" : settings.retry;
    $("#retry-count").value = hasCount ? settings.retry : "";
    $("#retry-delay").value = hasSeconds ? "seconds" : settings.retry_delay;
    $("#retry-seconds").value = hasSeconds ? settings.retry_delay : "";
    $("#web-port").value = settings.web_port ?? 8787;
    $("#web-host").value = settings.host ?? "127.0.0.1";
    $("#web-unsafe").checked = settings.unsafe ?? false;
    $("#web-disable-auth").checked = settings.disable_auth ?? false;
    updateRetryFields();
    updateWebFields();
    $("#save-settings").disabled = false;
    try {
        savedSettingsSignature = JSON.stringify(readSettings());
    } catch {
        savedSettingsSignature = null;
    }
    syncDirtyBadge();
    $("#settings-form").inert = false;
}

export function readSettings() {
    const retry = $("#retry").value;
    const delay = $("#retry-delay").value;
    const port = $("#web-port").valueAsNumber;
    const host = $("#web-host").value.trim();
    if (!Number.isInteger(port) || port < 0 || port > 65535) {
        throw new Error("Web 端口需要在 0–65535 之间。");
    }
    if (!host) throw new Error("请填写 Web 监听地址。");
    const retryCount = $("#retry-count").valueAsNumber;
    const retrySeconds = $("#retry-seconds").valueAsNumber;
    if (
        retry === "count" &&
        (!Number.isInteger(retryCount) ||
            retryCount < 0 ||
            retryCount > 4294967295)
    ) {
        throw new Error("重试次数需要是 0–4294967295 之间的整数。");
    }
    if (
        delay === "seconds" &&
        (!Number.isInteger(retrySeconds) ||
            retrySeconds < 1 ||
            retrySeconds > 4294967295)
    ) {
        throw new Error("每次等待秒数需要是 1–4294967295 之间的整数。");
    }
    return {
        log_level: $("#log-level").value,
        known_hosts: $("#default-known-hosts").value.trim() || null,
        identity: $("#default-identity").value.trim() || null,
        retry: retry === "count" ? retryCount : retry,
        retry_delay: delay === "seconds" ? retrySeconds : delay,
        web_port: port,
        host,
        unsafe: $("#web-unsafe").checked,
        disable_auth: $("#web-disable-auth").checked,
    };
}

export function initSettingsView() {
    // Do not accept edits while the initial configuration request is pending:
    // showSettings would otherwise silently replace those edits on arrival.
    $("#settings-form").inert = true;
    $("#retry").addEventListener("change", () => {
        updateRetryFields();
        syncDirtyBadge();
    });
    $("#retry-delay").addEventListener("change", () => {
        updateRetryFields();
        syncDirtyBadge();
    });
    $("#web-unsafe").addEventListener("change", () => {
        updateWebFields();
        syncDirtyBadge();
    });
    $("#settings-form").addEventListener("input", syncDirtyBadge);
    $("#settings-form").addEventListener("change", syncDirtyBadge);
    $("#settings-form").addEventListener("submit", async (event) => {
        event.preventDefault();
        const button = $("#save-settings");
        if (button.disabled) return;
        button.disabled = true;
        try {
            const payload = readSettings();
            await request("/api/config", {
                method: "PUT",
                body: payload,
            });
            savedSettingsSignature = JSON.stringify(payload);
            syncDirtyBadge();
            notify("全局设置已保存。");
        } catch (error) {
            notify(error.message, true);
        } finally {
            button.disabled = false;
        }
    });
}
