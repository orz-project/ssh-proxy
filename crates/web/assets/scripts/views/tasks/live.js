import {
    $,
    copyText,
    element,
    emptySmall,
    icon,
    reconcileKeyedList,
} from "../../dom.js";
import { renderResult } from "./results.js";

function updateLiveTunnelCard(card, task, handlers, deps) {
    const {
        taskTitle,
        taskIconName,
        cachedSection,
        reconcileSections,
        buildAuthPromptBanner,
        updateStopButton,
    } = deps;
    card._task = task;
    card.className = "live-tunnel-card";

    const top = cachedSection(
        card,
        "top",
        JSON.stringify([
            taskTitle(task),
            task.relay,
            task.status,
            Boolean(task.error),
        ]),
        () => {
            const top = element("div", "live-tunnel-top");
            const left = element("div", "task-details");
            const title = element("div", "live-tunnel-title");
            title.append(
                icon(taskIconName(task.operation), "icon icon-sm"),
                element("strong", "", taskTitle(task)),
            );
            left.append(title, element("span", "live-tunnel-meta", task.relay));
            const status = element("span", "mini-status running");
            status.classList.toggle("failed", Boolean(task.error));
            status.append(
                element("span", "status-dot"),
                document.createTextNode(task.status || "运行中"),
            );
            top.append(left, status);
            return top;
        },
    );

    const nodes = [top];
    if (task.address) {
        nodes.push(
            cachedSection(card, "endpoint", task.address, () => {
                const box = element("div", "live-tunnel-endpoint");
                box.append(element("code", "", task.address));
                const copyBtn = element("button", "icon-button", "");
                copyBtn.type = "button";
                copyBtn.setAttribute("aria-label", "复制地址");
                copyBtn.title = "复制地址";
                copyBtn.append(icon("copy", "icon icon-sm"));
                copyBtn.addEventListener("click", () => {
                    void copyText(task.address, "已复制转发地址。");
                });
                box.append(copyBtn);
                return box;
            }),
        );
    }
    if (task.auth) {
        nodes.push(
            cachedSection(
                card,
                "auth",
                JSON.stringify([task.auth.request_id, task.auth.prompt]),
                () => buildAuthPromptBanner(card._task, handlers),
            ),
        );
    }
    const actions = cachedSection(card, "actions", task.id, () => {
        const row = element("div", "live-tunnel-actions");
        const detailNote = element(
            "span",
            "live-tunnel-meta",
            task.detail || "",
        );
        row._detailNote = detailNote;
        row.append(detailNote);
        return row;
    });
    actions._detailNote.textContent = task.detail || "";
    updateStopButton(actions, card, "session-stop-button");
    nodes.push(actions);
    reconcileSections(card, nodes);
}

export function renderWorkbenchLive(tasks, handlers, deps) {
    const {
        taskTitle,
        cachedSection,
        reconcileSections,
        buildAuthPromptBanner,
    } = deps;
    const tunnelsBox = $("#workbench-tunnels");
    const tunnelCount = $("#live-tunnel-count");
    const toolBox = $("#workbench-tool-result");
    if (!tunnelsBox && !toolBox) return;

    const activeTunnels = tasks.filter(
        (task) =>
            task.active &&
            (task.operation === "publish" || task.operation === "connect"),
    );
    if (tunnelCount) tunnelCount.textContent = String(activeTunnels.length);

    if (tunnelsBox) {
        if (activeTunnels.length === 0) {
            tunnelsBox.replaceChildren(
                emptySmall(
                    "当前没有运行中的隧道，可在左侧发起访问或发布。",
                    "plug",
                ),
            );
        } else {
            reconcileKeyedList(
                tunnelsBox,
                activeTunnels,
                (task) => task.id,
                () => element("article", "live-tunnel-card"),
                (card, task) =>
                    updateLiveTunnelCard(card, task, handlers, deps),
            );
        }
    }

    if (toolBox) {
        const latestTool = tasks.find((task) =>
            ["speed", "list", "check", "install", "kill"].includes(
                task.operation,
            ),
        );
        if (!latestTool) {
            toolBox.replaceChildren(
                emptySmall(
                    "在中继工具页签执行测速、会话查询或代理检查后，结果将显示在这里。",
                    "gauge",
                ),
            );
        } else {
            reconcileKeyedList(
                toolBox,
                [latestTool],
                (task) => task.id,
                () => element("article", "live-tool-card"),
                (card, task) => {
                    card._task = task;
                    card.className = "live-tool-card";
                    const header = cachedSection(
                        card,
                        "header",
                        JSON.stringify([
                            taskTitle(task),
                            task.relay,
                            task.active,
                            task.status,
                            Boolean(task.error),
                        ]),
                        () => {
                            const head = element("div", "live-tool-header");
                            const copy = element("div", "task-details");
                            copy.append(
                                element("strong", "", taskTitle(task)),
                                element("span", "", task.relay),
                            );
                            const badge = element(
                                "span",
                                `mini-status${task.active ? " running" : ""}`,
                            );
                            badge.classList.toggle(
                                "failed",
                                Boolean(task.error),
                            );
                            if (task.active) {
                                badge.append(element("span", "status-dot"));
                            }
                            badge.append(
                                document.createTextNode(
                                    task.status ||
                                        (task.active ? "运行中" : "已结束"),
                                ),
                            );
                            head.append(copy, badge);
                            return head;
                        },
                    );
                    const nodes = [header];
                    if (task.auth) {
                        nodes.push(
                            cachedSection(
                                card,
                                "auth",
                                JSON.stringify([
                                    task.auth.request_id,
                                    task.auth.prompt,
                                ]),
                                () =>
                                    buildAuthPromptBanner(card._task, handlers),
                            ),
                        );
                    }
                    if (task.error) {
                        nodes.push(
                            cachedSection(card, "error", task.error, () =>
                                element("div", "task-warning", task.error),
                            ),
                        );
                    }
                    if (task.result) {
                        nodes.push(
                            cachedSection(
                                card,
                                "result",
                                JSON.stringify(task.result),
                                () =>
                                    renderResult(
                                        task.operation,
                                        task.result,
                                        task,
                                        handlers,
                                    ),
                            ),
                        );
                    }
                    reconcileSections(card, nodes);
                },
            );
        }
    }
}
