import { request } from "../api.js";
import { askConfirmation } from "../dialogs.js";
import { $, $$, notify } from "../dom.js";
import { state } from "../state.js";
import {
    initSshHostCombobox,
    updateSshHostPreview,
} from "./connections/combobox.js";
import {
    renderPresets as renderPresetList,
    saveCurrentAsPreset as savePresetFromPanel,
} from "./connections/presets_panel.js";

export { initSshHostCombobox, updateSshHostPreview };

export const operationLabels = {
    publish: "发布服务",
    connect: "访问服务",
    list: "查询会话",
    kill: "停止中继会话",
    speed: "网络测速",
    check: "检查中继代理",
    install: "安装/更新中继代理",
};

let launchPaths = { identity: null, known_hosts: null };

export function showConnection(values, { lockPaths = true, operation } = {}) {
    if (lockPaths) {
        launchPaths = {
            identity: values.identity ?? null,
            known_hosts: values.known_hosts ?? null,
        };
    }
    const role = operation ?? $("#service-role")?.value ?? "connect";
    const isPublish = role === "publish";
    $("#relay-host").value = values.relay ?? "";
    $("#relay-port").value = values.ssh_port ?? "";
    $("#relay-user").value = values.ssh_user ?? "";
    $("#relay-auth").value = values.auth ?? "Auto";
    $("#relay-identity").value = launchPaths.identity ?? values.identity ?? "";
    $("#known-hosts").value =
        launchPaths.known_hosts ?? values.known_hosts ?? "";
    $("#relay-identity").readOnly = launchPaths.identity != null;
    $("#known-hosts").readOnly = launchPaths.known_hosts != null;
    $("#target-host").value = isPublish
        ? (values.target_host ?? "127.0.0.1")
        : (values.local_host ?? "127.0.0.1");
    $("#target-port").value = isPublish
        ? (values.target_port ?? "")
        : (values.local_port ?? "");
    $("#proxy-port").value = values.relay_port ?? "";
    $("#device-name").value = values.device ?? "device";
    $("#agent-path").value =
        values.agent_path_explicit ||
        (values.agent_path && values.agent_path !== "ssh-proxy-agent")
            ? (values.agent_path ?? "")
            : "";
    $("#connect-timeout").value = values.connect_timeout_secs ?? "";
    updateSshHostPreview();
}

export function updateServiceRole() {
    const operation = $("#service-role")?.value || "connect";
    const addressLabel = $("#target-address-label");
    const portLabel = $("#target-port-label");
    const help = $("#service-help");
    const directionPill = $("#endpoint-direction-pill");
    const submitLabel = $("#connection-submit-label");
    if (addressLabel) {
        addressLabel.textContent =
            operation === "publish" ? "本地服务地址" : "本地监听地址";
    }
    if (portLabel) {
        portLabel.textContent =
            operation === "publish" ? "本地服务端口" : "本地监听端口";
    }
    if (directionPill) {
        directionPill.textContent =
            operation === "publish"
                ? "本地服务 → 中继端口"
                : "中继端口 → 本地监听";
    }
    if (help && state.workbenchTab !== "tools") {
        help.textContent =
            operation === "publish"
                ? "发布：将这台设备的本地 TCP 服务暴露到中继端口，供远端客户端连接。"
                : "访问：在这台设备监听本地端口，通过中继安全连接远端已发布服务。";
    }
    if (submitLabel) {
        submitLabel.textContent =
            operation === "publish" ? "发布服务" : "访问服务";
    }
}

export function setWorkbenchTab(tab) {
    const normalized = ["connect", "publish", "tools"].includes(tab)
        ? tab
        : "connect";
    state.workbenchTab = normalized;
    for (const button of $$("[data-workbench-tab]")) {
        const active = button.dataset?.workbenchTab === normalized;
        button.classList?.toggle("active", active);
        button.setAttribute?.("aria-selected", String(active));
    }
    const isTools = normalized === "tools";
    const tunnelSection = $("#tunnel-fields-section");
    const toolsSection = $("#tools-section");
    const formActions = $("#tunnel-form-actions");
    const proxyNote = $("#proxy-port-note");
    if (tunnelSection) tunnelSection.hidden = isTools;
    if (toolsSection) toolsSection.hidden = !isTools;
    if (formActions) formActions.hidden = isTools;
    const submit = $("#connection-submit");
    // A hidden submit button is still the form's implicit Enter-key target.
    // Never let the tools scene submit the previously selected tunnel role.
    if (submit) submit.disabled = isTools;
    if (proxyNote) {
        proxyNote.textContent = isTools
            ? "可选 · 测速或停止指定端口时填写"
            : "必填";
    }
    if (isTools) {
        const help = $("#service-help");
        if (help) {
            help.textContent =
                "工具：针对上方 SSH 中继服务器执行测速、活动会话查询、代理安装与停止操作。";
        }
    } else {
        const role = $("#service-role");
        if (role) role.value = normalized;
        updateServiceRole();
    }
}

export function applyConnectionOptions(options, operation = "connect") {
    if (!options) return;
    showConnection(options, { lockPaths: false, operation });
    const hasAdvanced = Boolean(
        options.agent_path_explicit ||
        (options.agent_path && options.agent_path !== "ssh-proxy-agent") ||
        options.connect_timeout_secs ||
        options.identity ||
        options.known_hosts,
    );
    const details = $("#advanced-connection-details");
    if (details && hasAdvanced) details.open = true;

    const targetTab =
        operation === "publish"
            ? "publish"
            : operation === "connect"
              ? "connect"
              : "tools";
    setWorkbenchTab(targetTab);
}

export function readConnection(operation) {
    const agentPath = $("#agent-path").value.trim();
    const numberOrNull = (selector) => {
        const field = $(selector);
        return field.value === "" && !field.validity.badInput
            ? null
            : field.valueAsNumber;
    };
    const host = $("#target-host").value.trim();
    const port = numberOrNull("#target-port");
    return {
        relay: $("#relay-host").value.trim(),
        ssh_port: numberOrNull("#relay-port"),
        ssh_user: $("#relay-user").value.trim() || null,
        auth: $("#relay-auth").value,
        identity: $("#relay-identity").value.trim() || null,
        known_hosts: $("#known-hosts").value.trim() || null,
        ...(operation === "publish"
            ? { target_host: host, target_port: port }
            : operation === "connect"
              ? { local_host: host, local_port: port }
              : {}),
        relay_port: numberOrNull("#proxy-port"),
        device: $("#device-name").value.trim() || "device",
        ...(agentPath && {
            agent_path: agentPath,
            agent_path_explicit: true,
        }),
        connect_timeout_secs: numberOrNull("#connect-timeout"),
    };
}

export function validateConnection(operation, connection) {
    if (!connection.relay) throw new Error("请填写 SSH 主机别名或地址。");
    const timeout = connection.connect_timeout_secs;
    if (
        timeout != null &&
        (!Number.isInteger(timeout) || timeout < 1 || timeout > 300)
    ) {
        throw new Error("连接超时需要在 1–300 秒之间。");
    }
    const ports = [[connection.ssh_port, "SSH 端口"]];
    if (operation === "publish") {
        ports.push([connection.target_port, "目标服务端口"]);
    } else if (operation === "connect") {
        ports.push([connection.local_port, "本地监听端口"]);
    }
    if (["publish", "connect", "speed", "kill"].includes(operation)) {
        ports.push([connection.relay_port, "中继端口"]);
    }
    for (const [value, label] of ports) {
        if (
            value != null &&
            (!Number.isInteger(value) || value < 1 || value > 65535)
        ) {
            throw new Error(`${label}需要在 1–65535 之间。`);
        }
    }
    if (operation === "publish") {
        if (!connection.target_host) throw new Error("请填写目标服务地址。");
        if (connection.target_port == null || connection.relay_port == null) {
            throw new Error("发布服务时，请填写目标服务端口和中继端口。");
        }
    } else if (operation === "connect") {
        if (!connection.local_host) throw new Error("请填写本地监听地址。");
        if (connection.local_port == null || connection.relay_port == null) {
            throw new Error("访问服务时，请填写本地监听端口和中继端口。");
        }
    }
}

export function resolveKillTarget(connection, overrideTarget) {
    if (overrideTarget) return overrideTarget;
    if (connection.relay_port != null) {
        return { scope: "relay_port", relay_port: connection.relay_port };
    }
    throw new Error("请填写要停止的中继端口，或选择「停止全部会话」。");
}

export async function startOperation(
    operation,
    sourceButton,
    { onStarted, overrideTarget, connectionOptions } = {},
) {
    if (
        !connectionOptions &&
        sourceButton?.type === "submit" &&
        state.workbenchTab === "tools"
    ) {
        return;
    }
    if (!connectionOptions && ["publish", "connect"].includes(operation)) {
        const role = $("#service-role");
        if (role) role.value = operation;
        updateServiceRole();
    }
    // A listed session belongs to its original relay, not to the currently edited form.
    const connection = connectionOptions
        ? { ...connectionOptions }
        : readConnection(operation);
    validateConnection(operation, connection);
    if (operation === "kill") {
        const killTarget = resolveKillTarget(connection, overrideTarget);
        connection.kill_target = killTarget;
        let title = "停止全部中继会话？";
        let message =
            "将停止当前 SSH 账户在这台中继服务器上的全部发布和访问会话。";
        if (killTarget.scope === "relay_port") {
            title = `停止中继端口 ${killTarget.relay_port}？`;
            message = `将停止中继端口 ${killTarget.relay_port} 上关联的发布或访问会话。`;
        } else if (killTarget.scope === "session") {
            title = `停止会话 ${killTarget.session_id}？`;
            message = `将停止会话 ${killTarget.session_id} 并关闭其关联转发连接。`;
        }
        const confirmed = await askConfirmation(title, message);
        if (!confirmed) return;
    }

    const button = sourceButton ?? $("#connection-form .button-primary");
    const previousContent = button
        ? [...button.childNodes].map((node) => node.cloneNode(true))
        : [];
    if (button) {
        button.disabled = true;
        button.textContent = "正在启动…";
    }
    try {
        await request("/api/tasks", {
            method: "POST",
            body: { operation, ...connection },
        });
        notify(`${operationLabels[operation] ?? operation}任务已启动。`);
        onStarted?.();
    } finally {
        if (button) {
            button.disabled =
                button === $("#connection-submit") &&
                state.workbenchTab === "tools";
            button.replaceChildren(...previousContent);
        }
        updateServiceRole();
    }
}

const presetHandlers = {
    applyConnectionOptions,
    readConnection,
    startOperation,
    validateConnection,
};

export function renderPresets() {
    return renderPresetList(presetHandlers);
}

export function saveCurrentAsPreset() {
    return savePresetFromPanel(presetHandlers);
}
