import { request } from "./api.js";
import { $, copyText, element, icon, notify } from "./dom.js";
import { state } from "./state.js";

export function askPresetName(defaultName = "") {
    return new Promise((resolve) => {
        const dialog = $("#preset-dialog");
        const input = $("#preset-name-input");
        const form = $("#preset-form");
        const cancelButton = $("#preset-cancel");
        if (!dialog || !input || !form || dialog.open) {
            resolve(null);
            return;
        }
        input.value = defaultName;
        const finish = (value) => {
            dialog.close();
            form.removeEventListener("submit", submit);
            cancelButton?.removeEventListener("click", cancel);
            dialog.removeEventListener("cancel", escape);
            resolve(value);
        };
        const submit = (event) => {
            event.preventDefault();
            const trimmed = input.value.trim();
            if (!trimmed) {
                input.focus();
                return;
            }
            finish(trimmed);
        };
        const cancel = () => finish(null);
        const escape = (event) => {
            event.preventDefault();
            finish(null);
        };
        form.addEventListener("submit", submit);
        cancelButton?.addEventListener("click", cancel);
        dialog.addEventListener("cancel", escape);
        dialog.showModal();
        input.focus();
        input.select?.();
    });
}

export function askConfirmation(title, message) {
    return new Promise((resolve) => {
        const dialog = $("#confirm-dialog");
        if (dialog.open) {
            resolve(false);
            return;
        }
        const form = $("#confirm-form");
        $("#confirm-title").textContent = title;
        $("#confirm-copy").textContent = message;
        const finish = (confirmed) => {
            dialog.close();
            form.removeEventListener("submit", submit);
            $("#confirm-cancel").removeEventListener("click", cancel);
            dialog.removeEventListener("cancel", escape);
            resolve(confirmed);
        };
        const submit = (event) => {
            event.preventDefault();
            finish(true);
        };
        const cancel = () => finish(false);
        const escape = (event) => {
            event.preventDefault();
            finish(false);
        };
        form.addEventListener("submit", submit);
        $("#confirm-cancel").addEventListener("click", cancel);
        dialog.addEventListener("cancel", escape);
        dialog.showModal();
    });
}

export function showPendingAuth() {
    if (state.authentication) return;
    const tasks = state.snapshot.tasks ?? [];
    for (const [id, requestId] of state.shownInstallPrompts) {
        const task = tasks.find((item) => item.id === id);
        if (!task?.active || task.auth?.request_id !== requestId) {
            state.shownInstallPrompts.delete(id);
        }
    }
    const next = tasks.find(
        (task) =>
            task.active &&
            task.auth &&
            !(
                task.auth.prompt.AgentInstall &&
                state.shownInstallPrompts.get(task.id) === task.auth.request_id
            ),
    );
    if (next) showAuthDialog(next);
}

export function syncAuthDialogWithTasks(tasks) {
    if (state.authentication) {
        const current = tasks.find(
            (task) => task.id === state.authentication.taskId,
        );
        if (
            !current?.active ||
            current.auth?.request_id !== state.authentication.requestId
        ) {
            $("#auth-dialog")?.close();
        }
    }
    showPendingAuth();
}

export function showAuthDialog(task) {
    const dialog = $("#auth-dialog");
    if (!dialog || state.authentication) return;
    const fields = $("#auth-fields");
    fields.replaceChildren();
    $("#auth-context").textContent = [task.id, task.relay]
        .filter(Boolean)
        .join(" · ");
    const [[kind, data]] = Object.entries(task.auth.prompt);
    const install = kind === "AgentInstall";
    if (install) state.shownInstallPrompts.set(task.id, task.auth.request_id);

    const submitButton = $("#auth-submit");
    const cancelButton = $("#auth-cancel");
    submitButton.disabled = false;
    cancelButton.disabled = false;
    const symbolName = install
        ? "download-cloud"
        : kind === "HostKey"
          ? "key"
          : "lock";
    $("#auth-symbol")?.replaceChildren(icon(symbolName, "icon icon-lg"));
    $("#auth-submit-label").textContent = install
        ? "安装中继代理"
        : kind === "HostKey"
          ? "信任并继续"
          : "确认并继续";
    cancelButton.textContent = install ? "暂不安装" : "取消";

    let buildResponse;
    if (install) {
        $("#auth-title").textContent = "需要安装中继代理";
        $("#auth-copy").textContent =
            `中继服务器 ${data.host} 尚未在 ${data.path} 安装 ssh-proxy-agent。是否由当前 SSH 账户自动安装后继续？`;
        buildResponse = () => ({ type: "install" });
    } else if (kind === "HostKey") {
        $("#auth-title").textContent = "首次连接主机密钥确认";
        $("#auth-copy").textContent =
            "这是第一次连接该 SSH 服务器。请核对以下主机指纹后再信任。";
        const hostText = `${data.host}:${data.port}`;
        [
            ["主机", hostText, false],
            ["密钥算法", data.algorithm, false],
            ["指纹", data.fingerprint, true],
        ].forEach(([label, value, copyable]) => {
            const box = element("div", "auth-meta");
            box.append(element("span", "", label));
            if (copyable) {
                const row = element("div", "auth-meta-copy");
                row.append(element("code", "", value));
                const copyBtn = element("button", "icon-button", "");
                copyBtn.type = "button";
                copyBtn.setAttribute?.("aria-label", "复制主机指纹");
                copyBtn.title = "复制主机指纹";
                copyBtn.append(icon("copy", "icon icon-sm"));
                copyBtn.addEventListener("click", () => {
                    void copyText(value, "已复制主机指纹。");
                });
                row.append(copyBtn);
                box.append(row);
            } else {
                box.append(element("code", "", value));
            }
            fields.append(box);
        });
        buildResponse = () => ({ type: "trust" });
    } else if (kind === "KeyboardInteractive") {
        $("#auth-title").textContent = "输入 SSH 验证信息";
        $("#auth-copy").textContent = [data.name, data.instructions]
            .filter(Boolean)
            .join("\n");
        const inputs = [];
        for (const promptItem of data.prompts ?? []) {
            const label = element("label", "auth-field");
            label.append(element("span", "", promptItem.label));
            const input = element("input", "auth-input");
            input.type = promptItem.echo ? "text" : "password";
            input.autocomplete = promptItem.echo ? "off" : "current-password";
            input.required = true;
            label.append(input);
            fields.append(label);
            inputs.push(input);
        }
        buildResponse = () => ({
            type: "answers",
            answers: inputs.map((input) => input.value),
        });
    } else {
        $("#auth-title").textContent = "输入口令或密码";
        $("#auth-copy").textContent = data?.label || "SSH 服务器请求身份验证。";
        const label = element("label", "auth-field");
        label.append(element("span", "", "口令或密码"));
        const input = element("input", "auth-input");
        input.type = "password";
        input.autocomplete = "current-password";
        input.required = true;
        label.append(input);
        fields.append(label);
        buildResponse = () => ({ type: "answers", answers: [input.value] });
    }

    const form = $("#auth-form");
    const requestId = task.auth.request_id;
    const authentication = { taskId: task.id, requestId };
    state.authentication = authentication;
    const isCurrent = () => state.authentication === authentication;
    const submit = async (event) => {
        event.preventDefault();
        submitButton.disabled = true;
        cancelButton.disabled = true;
        try {
            await request(`/api/tasks/${encodeURIComponent(task.id)}/auth`, {
                method: "POST",
                body: { request_id: requestId, response: buildResponse() },
            });
            if (isCurrent()) {
                form.reset();
                dialog.close();
            }
        } catch (error) {
            notify(error.message, true);
            if (isCurrent()) submitButton.disabled = false;
        } finally {
            if (isCurrent()) cancelButton.disabled = false;
        }
    };
    const cancel = async () => {
        if (cancelButton.disabled) return;
        cancelButton.disabled = true;
        submitButton.disabled = true;
        try {
            await request(`/api/tasks/${encodeURIComponent(task.id)}/auth`, {
                method: "POST",
                body: { request_id: requestId, response: { type: "cancel" } },
            });
        } catch (error) {
            notify(error.message, true);
        }
        if (isCurrent()) {
            form.reset();
            dialog.close();
        }
    };
    const escape = (event) => {
        event.preventDefault();
        void cancel();
    };
    const close = () => {
        state.authentication = null;
        form.removeEventListener("submit", submit);
        cancelButton.removeEventListener("click", cancel);
        dialog.removeEventListener("cancel", escape);
        fields.replaceChildren();
        submitButton.disabled = false;
        cancelButton.disabled = false;
        showPendingAuth();
    };
    form.addEventListener("submit", submit);
    cancelButton.addEventListener("click", cancel);
    dialog.addEventListener("cancel", escape);
    dialog.addEventListener("close", close, { once: true });
    dialog.showModal();
    if (install) cancelButton.focus();
    else $("input", fields)?.focus();
}
