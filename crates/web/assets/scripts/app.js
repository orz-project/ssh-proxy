import { connectEvents, initializeSession, request } from "./api.js";
import { showAuthDialog, syncAuthDialogWithTasks } from "./dialogs.js";
import { $, $$, notify } from "./dom.js";
import { loadPresets } from "./presets.js";
import {
    applyLogAppend,
    applyLogsClear,
    applySnapshot,
    applyTaskRemove,
    applyTaskUpsert,
    state,
} from "./state.js";
import { initTheme } from "./theme.js";
import {
    applyConnectionOptions,
    initSshHostCombobox,
    renderPresets,
    saveCurrentAsPreset,
    setWorkbenchTab,
    showConnection,
    startOperation,
    updateServiceRole,
    updateSshHostPreview,
} from "./views/connections.js";
import { initLogsView, renderLogs } from "./views/logs.js";
import { initSettingsView, showSettings } from "./views/settings.js";
import {
    filterTasks,
    isTaskExpanded,
    renderTasks,
    setAllTasksExpanded,
} from "./views/tasks.js";

function setPage(page) {
    if (page === "main-content") {
        $("#main-content").focus();
        return;
    }
    if (!["connections", "management", "logs", "settings"].includes(page)) {
        page = "connections";
    }
    const changed = state.activePage !== page;
    state.activePage = page;
    for (const panel of $$(".page")) {
        panel.classList.toggle("active", panel.id === `page-${page}`);
    }
    for (const item of $$(".nav-item")) {
        const active = item.dataset.page === page;
        item.classList.toggle("active", active);
        if (active) item.setAttribute("aria-current", "page");
        else item.removeAttribute("aria-current");
    }
    $("#breadcrumb-page").textContent = {
        connections: "连接工作台",
        management: "任务",
        logs: "日志",
        settings: "设置",
    }[page];
    if (window.location.hash !== `#${page}`) window.location.hash = page;
    if (changed) window.scrollTo({ top: 0, behavior: "instant" });
    if (page === "logs") renderLogs();
}

const taskViewHandlers = {
    onShowAuth: (task) => showAuthDialog(task),
    onRefillTask: (task) => {
        if (!task?.connection) return;
        applyConnectionOptions(task.connection, task.operation);
        setPage("connections");
        notify("已将任务参数回填到连接工作台。");
    },
    onKillSession: async (overrideTarget, connectionOptions, button) => {
        try {
            await startOperation("kill", button, {
                overrideTarget,
                connectionOptions,
            });
        } catch (error) {
            notify(error.message, true);
        }
    },
};

function renderAllTasksAndAuth() {
    renderTasks(taskViewHandlers);
    syncAuthDialogWithTasks(state.snapshot.tasks ?? []);
}

function renderAllFromSnapshot(snapshot) {
    applySnapshot(snapshot);
    renderAllTasksAndAuth();
    renderLogs();
}

function handleSseEvent(eventName, payload) {
    switch (eventName) {
        case "snapshot":
            renderAllFromSnapshot(payload);
            break;
        case "task_upsert":
            applyTaskUpsert(payload);
            renderAllTasksAndAuth();
            break;
        case "task_remove":
            applyTaskRemove(payload?.id);
            renderAllTasksAndAuth();
            break;
        case "log_append":
            applyLogAppend(payload);
            renderLogs();
            break;
        case "logs_clear":
            applyLogsClear();
            renderLogs();
            break;
        default:
            break;
    }
}

function updateConnectionBanner(connected, error) {
    const status = $("#connection-status");
    const label = $("#connection-status-text");
    status.classList.toggle("connected", connected);
    status.classList.toggle("disconnected", !connected);
    label.textContent = connected
        ? "已连接本地控制台"
        : error?.initialization
          ? `控制台初始化失败：${error.message}`
          : error?.status === 403
            ? "会话已失效，请使用启动时的完整地址重新打开"
            : "连接已断开，正在重连…";
}

function setTaskFilter(filter) {
    state.taskFilter = filter || "all";
    const select = $("#task-filter");
    if (select) select.value = state.taskFilter;
    for (const pill of $$("[data-task-filter]")) {
        const active = pill.dataset.taskFilter === state.taskFilter;
        pill.classList.toggle("active", active);
        pill.setAttribute("aria-pressed", String(active));
    }
    renderTasks(taskViewHandlers);
}

async function init() {
    initTheme();
    // A delayed defaults response must not overwrite a preset refill or a
    // connection the user is already editing. Keep the workbench unavailable
    // until authentication and its launch defaults have been applied.
    const connectionForm = $("#connection-form");
    connectionForm.inert = true;
    try {
        await initializeSession();
        await request("/api/defaults")
            .then(showConnection)
            .catch((error) => notify(error.message, true));
    } finally {
        connectionForm.inert = false;
    }
    state.presets = loadPresets();
    renderPresets();

    $("#web-authentication-status").textContent = state.sessionToken
        ? "会话认证已启用"
        : "会话认证已关闭";
    setPage(window.location.hash.slice(1));
    window.addEventListener("hashchange", () =>
        setPage(window.location.hash.slice(1)),
    );

    for (const item of $$(".nav-item")) {
        item.addEventListener("click", () => setPage(item.dataset.page));
    }
    for (const button of $$("[data-page-link]")) {
        button.addEventListener("click", () =>
            setPage(button.dataset.pageLink),
        );
    }
    $("#metric-presets-card")?.addEventListener("click", () => {
        $("#presets-panel")?.scrollIntoView({ behavior: "smooth" });
    });

    for (const tab of $$("[data-workbench-tab]")) {
        tab.addEventListener("click", () =>
            setWorkbenchTab(tab.dataset.workbenchTab),
        );
    }
    setWorkbenchTab("connect");

    for (const button of $$("[data-operation]")) {
        button.addEventListener("click", async () => {
            try {
                await startOperation(button.dataset.operation, button, {
                    ...(button.dataset.killAll === "true" && {
                        overrideTarget: { scope: "all" },
                    }),
                });
            } catch (error) {
                notify(error.message, true);
            }
        });
    }

    initSshHostCombobox();
    $("#service-role").addEventListener("change", updateServiceRole);
    updateServiceRole();

    $("#save-preset-button")?.addEventListener("click", async () => {
        try {
            await saveCurrentAsPreset();
        } catch (error) {
            notify(error.message, true);
        }
    });

    $("#connection-form").addEventListener("submit", async (event) => {
        event.preventDefault();
        if (state.workbenchTab === "tools") return;
        try {
            const operation = $("#service-role").value || "connect";
            await startOperation(operation, event.submitter);
        } catch (error) {
            notify(error.message, true);
        }
    });

    initSettingsView();
    initLogsView();

    for (const pill of $$("[data-task-filter]")) {
        pill.addEventListener("click", () =>
            setTaskFilter(pill.dataset.taskFilter),
        );
    }
    $("#task-filter")?.addEventListener("change", (event) => {
        setTaskFilter(event.target.value);
    });
    $("#toggle-all-tasks")?.addEventListener("click", () => {
        const tasks = filterTasks(state.snapshot.tasks ?? [], state.taskFilter);
        const allExpanded = tasks.length > 0 && tasks.every(isTaskExpanded);
        setAllTasksExpanded(tasks, !allExpanded);
        renderTasks(taskViewHandlers);
    });
    $("#prune-tasks")?.addEventListener("click", async () => {
        try {
            const res = await request("/api/tasks/prune", {
                method: "POST",
                body: {},
            });
            notify(
                res.removed > 0
                    ? `已清理 ${res.removed} 个已结束任务。`
                    : "没有可清理的已结束任务。",
            );
        } catch (error) {
            notify(error.message, true);
        }
    });

    $("#log-search").addEventListener("input", (event) => {
        state.logQuery = event.target.value;
        renderLogs();
    });

    $("#clear-logs").addEventListener("click", async () => {
        try {
            await request("/api/tasks/clear", { method: "POST", body: {} });
        } catch (error) {
            notify(error.message, true);
        }
    });

    const report = (error) => notify(error.message, true);
    request("/api/config").then(showSettings).catch(report);
    request("/api/ssh-hosts")
        .then((res) => {
            state.sshHosts = Array.isArray(res?.hosts) ? res.hosts : [];
            state.sshHostsWarning = res?.warning ?? null;
            updateSshHostPreview();
            if (state.sshHostsWarning) {
                notify(
                    `读取 ~/.ssh/config 时出现告警：${state.sshHostsWarning}`,
                    true,
                );
            }
        })
        .catch(() => {});
    request("/api/tasks")
        .then(renderAllFromSnapshot)
        .catch(report)
        .finally(() =>
            connectEvents(
                {
                    onEvent: handleSseEvent,
                    onParseError: () =>
                        notify("实时任务状态读取失败，请刷新页面。", true),
                },
                updateConnectionBanner,
            ),
        );
}

init().catch((error) => {
    error.initialization = true;
    updateConnectionBanner(false, error);
    notify(error.message, true);
});
