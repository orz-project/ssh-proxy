import { request } from "../api.js";
import {
    $,
    appendTextItem,
    copyText,
    element,
    emptySmall,
    icon,
    notify,
    reconcileKeyedList,
    resultTile,
} from "../dom.js";
import { state } from "../state.js";
import { renderWorkbenchLive } from "./tasks/live.js";
import { renderResult } from "./tasks/results.js";
import { operationLabels } from "./connections.js";

function taskTitle(task) {
    return operationLabels[task.operation] ?? task.label ?? task.operation;
}

function taskIconName(operation) {
    return (
        {
            publish: "upload",
            connect: "download",
            speed: "gauge",
            list: "list",
            kill: "stop-circle",
            check: "shield-check",
            install: "download-cloud",
        }[operation] ?? "layers"
    );
}

export function isTaskExpanded(task) {
    if (state.expandedTasks?.has(task.id)) {
        return state.expandedTasks.get(task.id);
    }
    return Boolean(task.active || task.auth || task.error || task.result);
}

export function setAllTasksExpanded(tasks, expanded) {
    if (!state.expandedTasks) state.expandedTasks = new Map();
    for (const task of tasks) {
        state.expandedTasks.set(task.id, expanded);
    }
}

function cachedSection(row, key, signature, build) {
    row._sections ??= new Map();
    const previous = row._sections.get(key);
    if (previous?.signature === signature) return previous.node;
    const node = build();
    row._sections.set(key, { signature, node });
    return node;
}

function reconcileSections(container, nodes) {
    const desired = nodes.filter(Boolean);
    for (const child of [...container.children]) {
        if (!desired.includes(child)) child.remove();
    }
    let cursor = container.firstElementChild;
    for (const node of desired) {
        if (node !== cursor) container.insertBefore(node, cursor);
        else cursor = cursor.nextElementSibling;
    }
}

async function requestTaskStop(task, button) {
    button.disabled = true;
    try {
        await request(`/api/tasks/${encodeURIComponent(task.id)}`, {
            method: "DELETE",
        });
        notify(
            task.ever_ready ? "已发送任务结束请求。" : "已发送任务取消请求。",
        );
    } catch (error) {
        notify(error.message, true);
    } finally {
        button.disabled = false;
    }
}

function updateStopButton(actions, row, className) {
    if (!actions._stopButton) {
        const button = element("button", className);
        button.type = "button";
        button.addEventListener("click", () =>
            requestTaskStop(row._task, button),
        );
        actions._stopButton = button;
        actions.append(button);
    }
    actions._stopButton.textContent = row._task.ever_ready
        ? "结束任务"
        : "取消任务";
}

function buildAuthPromptBanner(task, handlers) {
    const prompt = element("button", "auth-pending");
    prompt.type = "button";
    const label = task.auth.prompt.AgentInstall
        ? "需要确认安装中继代理"
        : "需要 SSH 身份认证";
    prompt.append(
        element("span", "", label),
        element("span", "", "立即处理 →"),
    );
    prompt.addEventListener("click", () => handlers?.onShowAuth?.(task));
    return prompt;
}

export function updateTaskRow(row, task, compact, handlers) {
    row._task = task;
    row.className = compact ? "recent-row" : "task-row";
    const main = cachedSection(
        row,
        "main",
        JSON.stringify([
            task.operation,
            taskTitle(task),
            task.address || task.detail || task.relay,
        ]),
        () => {
            const main = element(
                "div",
                compact ? "task-main compact-task-main" : "task-main",
            );
            const symbol = element("span", "task-mark");
            symbol.setAttribute("aria-hidden", "true");
            symbol.append(icon(taskIconName(task.operation), "icon icon-sm"));
            const copy = element("div", compact ? "task-copy" : "task-details");
            copy.append(element("strong", "", taskTitle(task)));
            copy.append(
                element("span", "", task.address || task.detail || task.relay),
            );
            main.append(symbol, copy);
            return main;
        },
    );
    const status = cachedSection(
        row,
        "status",
        JSON.stringify([task.active, task.status, Boolean(task.error)]),
        () => {
            const status = element(
                "span",
                compact
                    ? `mini-status${task.active ? " running" : ""}`
                    : `task-status${task.active ? " running" : ""}`,
            );
            status.classList.toggle("failed", Boolean(task.error));
            if (task.active) status.append(element("span", "status-dot"));
            status.append(
                document.createTextNode(
                    task.status || (task.active ? "运行中" : "已结束"),
                ),
            );
            return status;
        },
    );
    const children = [main, status];
    if (!compact) {
        const expandedState = isTaskExpanded(task);
        const actions = cachedSection(
            row,
            "actions",
            JSON.stringify([task.active, Boolean(task.connection)]),
            () => {
                const actions = element("div", "task-actions");
                if (task.connection) {
                    const refill = element("button", "task-action", "回填");
                    refill.type = "button";
                    refill.title = "回填参数到连接工作台";
                    refill.addEventListener("click", () => {
                        handlers?.onRefillTask?.(row._task);
                    });
                    actions.append(refill);
                }
                const toggle = element(
                    "button",
                    "task-action",
                    expandedState ? "收起" : "展开",
                );
                toggle.type = "button";
                toggle.setAttribute("aria-expanded", String(expandedState));
                actions._toggle = toggle;
                toggle.addEventListener("click", () => {
                    const next = !isTaskExpanded(row._task);
                    state.expandedTasks.set(row._task.id, next);
                    updateTaskRow(row, row._task, false, handlers);
                    updateExpandAllButton(
                        filterTasks(
                            state.snapshot.tasks ?? [],
                            state.taskFilter,
                        ),
                    );
                });
                actions.append(toggle);
                return actions;
            },
        );
        if (task.active)
            updateStopButton(actions, row, "task-action cancel-action");
        actions._toggle.textContent = expandedState ? "收起" : "展开";
        actions._toggle.setAttribute("aria-expanded", String(expandedState));
        children.push(actions);
        if (task.auth) {
            const prompt = cachedSection(
                row,
                "auth",
                JSON.stringify([task.auth.request_id, task.auth.prompt]),
                () => buildAuthPromptBanner(row._task, handlers),
            );
            children.push(prompt);
        }
        row._detail ??= element("div", "task-expanded");
        row._detail.hidden = !expandedState;
        const details = cachedSection(
            row,
            "details",
            JSON.stringify([
                task.relay,
                task.detail || task.status,
                task.address,
                task.error,
            ]),
            () => {
                const details = element("div", "detail-grid");
                appendTextItem(details, "中继服务器", task.relay);
                appendTextItem(details, "任务状态", task.detail || task.status);
                if (task.address) {
                    const item = element("div", "detail-item");
                    item.append(
                        element(
                            "span",
                            "",
                            task.operation === "publish"
                                ? "中继转发地址"
                                : "本地地址",
                        ),
                    );
                    const valueRow = element("div", "detail-value-row");
                    valueRow.append(element("strong", "", task.address));
                    const copyBtn = element("button", "icon-button", "");
                    copyBtn.type = "button";
                    copyBtn.setAttribute("aria-label", "复制地址");
                    copyBtn.title = "复制地址";
                    copyBtn.append(icon("copy", "icon icon-sm"));
                    copyBtn.addEventListener("click", () => {
                        void copyText(task.address, "已复制转发地址。");
                    });
                    valueRow.append(copyBtn);
                    item.append(valueRow);
                    details.append(item);
                }
                if (task.error) appendTextItem(details, "结果", task.error);
                return details;
            },
        );
        const expanded = [details];
        if (Array.isArray(task.warnings) && task.warnings.length > 0) {
            expanded.push(
                cachedSection(
                    row,
                    "warnings",
                    JSON.stringify(task.warnings),
                    () => {
                        const warnBox = element("div", "task-warnings");
                        for (const warn of task.warnings) {
                            warnBox.append(
                                element(
                                    "div",
                                    "task-warning",
                                    `${warn.code}: ${warn.message}`,
                                ),
                            );
                        }
                        return warnBox;
                    },
                ),
            );
        }
        if (task.result) {
            // Status and warning deltas must not detach a focused session-stop button
            // or replace an unchanged result's text selection and scroll position.
            expanded.push(
                cachedSection(row, "result", JSON.stringify(task.result), () =>
                    renderResult(task.operation, task.result, task, handlers),
                ),
            );
        }
        reconcileSections(row._detail, expanded);
        children.push(row._detail);
    }
    reconcileSections(row, children);
}

const liveDependencies = {
    taskTitle,
    taskIconName,
    cachedSection,
    reconcileSections,
    buildAuthPromptBanner,
    updateStopButton,
};

export function filterTasks(tasks, filter = "all") {
    if (filter === "active") return tasks.filter((task) => task.active);
    if (filter === "finished") return tasks.filter((task) => !task.active);
    if (filter === "failed") return tasks.filter((task) => task.error);
    return tasks;
}

function updateExpandAllButton(tasks) {
    const button = $("#toggle-all-tasks");
    if (!button) return;
    const allExpanded = tasks.length > 0 && tasks.every(isTaskExpanded);
    button.textContent = allExpanded ? "全部折叠" : "全部展开";
    button.disabled = tasks.length === 0;
}

export function renderTasks(handlers) {
    const tasks = state.snapshot.tasks ?? [];
    const active = tasks.filter((task) => task.active).length;
    const finished = tasks.length - active;

    const taskCountEl = $("#task-count");
    if (taskCountEl) taskCountEl.textContent = String(active);
    const metricActiveEl = $("#metric-active");
    if (metricActiveEl) metricActiveEl.textContent = String(active);
    const metricActiveNote = $("#metric-active-note");
    if (metricActiveNote) {
        metricActiveNote.textContent =
            tasks.length > 0
                ? `共 ${tasks.length} 条记录 · 点击管理任务`
                : "点击查看全部任务";
    }

    const lastSpeed = tasks.find(
        (task) =>
            task.operation === "speed" &&
            task.result?.download_mbps !== undefined,
    )?.result;
    const metricSpeedEl = $("#metric-speed");
    if (metricSpeedEl) {
        metricSpeedEl.textContent = Number.isFinite(lastSpeed?.download_mbps)
            ? Number(lastSpeed.download_mbps).toFixed(1)
            : "—";
    }
    const metricSpeedNote = $("#metric-speed-note");
    if (metricSpeedNote) {
        if (lastSpeed && Number.isFinite(lastSpeed.download_mbps)) {
            const up = Number.isFinite(lastSpeed.upload_mbps)
                ? `上行 ${Number(lastSpeed.upload_mbps).toFixed(1)} Mbps`
                : "";
            const rtt = Number.isFinite(lastSpeed.rtt_ms)
                ? `RTT ${Number(lastSpeed.rtt_ms).toFixed(1)} ms`
                : "";
            metricSpeedNote.textContent =
                [up, rtt].filter(Boolean).join(" · ") || "最新测速结果";
        } else {
            metricSpeedNote.textContent = "尚未执行测速";
        }
    }

    renderWorkbenchLive(tasks, handlers, liveDependencies);

    const recent = $("#recent-tasks");
    if (recent) {
        if (tasks.length === 0) {
            recent.replaceChildren(emptySmall("尚无任务记录", "inbox"));
        } else {
            reconcileKeyedList(
                recent,
                tasks.slice(0, 3),
                (task) => task.id,
                () => element("article", "recent-row"),
                (row, task) => updateTaskRow(row, task, true, handlers),
            );
        }
    }

    const pruneBtn = $("#prune-tasks");
    if (pruneBtn) pruneBtn.disabled = finished === 0;

    const table = $("#task-table");
    const visible = filterTasks(tasks, state.taskFilter);
    const count = $("#task-visible-count");
    if (count) {
        count.textContent = `显示 ${visible.length} / 共 ${tasks.length} 个任务`;
    }
    updateExpandAllButton(visible);

    if (!table) return;
    if (visible.length === 0) {
        table.replaceChildren(
            emptySmall(
                tasks.length
                    ? "没有符合筛选条件的任务。"
                    : "尚未运行任何任务。请前往「连接工作台」启动服务或工具。",
                "layers",
            ),
        );
    } else {
        reconcileKeyedList(
            table,
            visible,
            (task) => task.id,
            () => element("article", "task-row"),
            (row, task) => updateTaskRow(row, task, false, handlers),
        );
    }
}
