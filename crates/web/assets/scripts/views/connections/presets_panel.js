import { askPresetName } from "../../dialogs.js";
import { $, element, emptySmall, icon, notify } from "../../dom.js";
import {
    deletePreset,
    loadPresets,
    presetSummary,
    savePreset,
} from "../../presets.js";
import { state } from "../../state.js";

export function renderPresets(handlers) {
    const list = $("#preset-list");
    const countLabel = $("#preset-count");
    const metricPresets = $("#metric-presets");
    const presets = state.presets ?? [];

    if (countLabel) countLabel.textContent = `${presets.length} 项`;
    if (metricPresets) metricPresets.textContent = String(presets.length);
    if (!list) return;

    if (presets.length === 0) {
        list.replaceChildren(
            emptySmall(
                "在左侧配置好隧道参数后，点击「保存为预设」即可快速复用。",
                "bookmark",
            ),
        );
        return;
    }

    list.replaceChildren();
    for (const preset of presets) {
        const row = element("div", "preset-row");
        const info = element("div", "preset-info");
        const titleLine = element("div", "preset-title-line");
        const tag = element(
            "span",
            `preset-role-tag${preset.operation === "publish" ? " publish" : ""}`,
            preset.operation === "publish" ? "发布" : "访问",
        );
        titleLine.append(tag, element("strong", "", preset.name));
        info.append(
            titleLine,
            element("span", "preset-summary", presetSummary(preset)),
        );

        const actions = element("div", "preset-actions");
        const fillBtn = element(
            "button",
            "button button-secondary button-compact",
            "填充",
        );
        fillBtn.type = "button";
        fillBtn.addEventListener("click", () => {
            handlers.applyConnectionOptions(preset, preset.operation);
            notify(`已填充预设「${preset.name}」。`);
        });

        const runBtn = element(
            "button",
            "button button-primary button-compact",
            "启动",
        );
        runBtn.type = "button";
        runBtn.addEventListener("click", async () => {
            try {
                await handlers.startOperation(preset.operation, runBtn, {
                    connectionOptions: {
                        relay: preset.relay,
                        ssh_port: preset.ssh_port,
                        ssh_user: preset.ssh_user,
                        auth: preset.auth,
                        identity: preset.identity,
                        known_hosts: preset.known_hosts,
                        ...(preset.operation === "publish"
                            ? {
                                  target_host: preset.target_host,
                                  target_port: preset.target_port,
                              }
                            : {
                                  local_host: preset.local_host,
                                  local_port: preset.local_port,
                              }),
                        relay_port: preset.relay_port,
                        device: preset.device,
                        ...(preset.agent_path_explicit && preset.agent_path
                            ? {
                                  agent_path: preset.agent_path,
                                  agent_path_explicit: true,
                              }
                            : {}),
                        connect_timeout_secs: preset.connect_timeout_secs,
                    },
                });
            } catch (error) {
                notify(error.message, true);
            }
        });

        const delBtn = element("button", "icon-button danger-icon", "");
        delBtn.type = "button";
        delBtn.setAttribute("aria-label", `删除预设 ${preset.name}`);
        delBtn.title = "删除预设";
        delBtn.append(icon("trash", "icon icon-sm"));
        delBtn.addEventListener("click", () => {
            state.presets = deletePreset(preset.id);
            renderPresets(handlers);
            notify(`已删除预设「${preset.name}」。`);
        });

        actions.append(fillBtn, runBtn, delBtn);
        row.append(info, actions);
        list.append(row);
    }
}

export async function saveCurrentAsPreset(handlers) {
    const operation = state.workbenchTab === "publish" ? "publish" : "connect";
    const connection = handlers.readConnection(operation);
    handlers.validateConnection(operation, connection);
    const defaultName = `${operation === "publish" ? "发布" : "访问"} ${connection.relay} :${connection.relay_port}`;
    const name = await askPresetName(defaultName);
    if (!name) return;
    state.presets = savePreset({
        name,
        operation,
        ...connection,
    });
    state.presets = loadPresets();
    renderPresets(handlers);
    notify(`已保存预设「${name}」。`);
}
