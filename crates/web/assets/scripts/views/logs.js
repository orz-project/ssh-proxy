import {
    $,
    $$,
    copyText,
    element,
    emptySmall,
    formatTime,
    notify,
    reconcileKeyedList,
} from "../dom.js";
import { state } from "../state.js";

function entryLevel(entry) {
    switch (entry?.level) {
        case "success":
            return "info";
        case "debug":
            return "debug";
        case "error":
            return "error";
        case "warn":
        case "warning":
            return "warn";
        default:
            return "info";
    }
}

function levelLabel(level) {
    if (level === "debug") return "[D]";
    if (level === "error") return "[E]";
    if (level === "warn") return "[W]";
    return "[I]";
}

function createLogRow() {
    const row = element("div", "log-row");
    row.append(
        element("span", "log-time"),
        element("span", "log-level-tag"),
        element("span", "log-message"),
    );
    return row;
}

function updateLogRow(row, entry) {
    const level = entryLevel(entry);
    const signature = `${entry.time}|${level}|${entry.message}`;
    if (row._signature === signature) return;
    row._signature = signature;
    row.className = `log-row level-${level}`;
    row.children[0].textContent = formatTime(entry.time);
    row.children[1].textContent = levelLabel(level);
    row.children[2].textContent = entry.message;
}

export function filterLogs(logs, query = "", level = "all") {
    const needle = query.trim().toLocaleLowerCase();
    if (!needle && level === "all") return logs;
    return logs.filter((entry) => {
        const currentLevel = entryLevel(entry);
        if (level === "error" && currentLevel !== "error") return false;
        if (
            level === "warn" &&
            currentLevel !== "warn" &&
            currentLevel !== "error"
        ) {
            return false;
        }
        if (needle) {
            return entry.message.toLocaleLowerCase().includes(needle);
        }
        return true;
    });
}

export function formatLogsAsText(logs) {
    return logs
        .map((entry) => {
            const time = formatTime(entry.time);
            // "刚刚" occupies four display columns; HH:mm:ss occupies eight.
            const timestamp = time === "刚刚" ? "[刚刚]    " : `[${time}]`;
            const level = levelLabel(entryLevel(entry));
            return `${timestamp} ${level} ${entry.message}`;
        })
        .join("\n");
}

function syncScrollControls() {
    const toggle = $("#toggle-log-scroll");
    const label = $("#toggle-log-scroll-label");
    if (toggle) {
        toggle.classList.toggle("active", state.logAutoScroll);
        toggle.setAttribute("aria-pressed", String(state.logAutoScroll));
        const use = toggle.querySelector?.("use");
        use?.setAttribute(
            "href",
            state.logAutoScroll ? "#icon-pause" : "#icon-play",
        );
    }
    if (label) {
        label.textContent = state.logAutoScroll ? "暂停滚动" : "恢复自动滚动";
    }
    const jump = $("#log-jump-bottom");
    const jumpLabel = $("#log-jump-label");
    if (jump) {
        const showJump = !state.logAutoScroll && state.pendingLogCount > 0;
        jump.hidden = !showJump;
        if (jumpLabel && showJump) {
            jumpLabel.textContent = `有 ${state.pendingLogCount} 条新日志 · 回到底部`;
        }
    }
}

let manuallyPaused = false;

function updateLogAutoScroll(enabled, scrollToBottom = false) {
    state.logAutoScroll = enabled;
    if (enabled) {
        state.pendingLogCount = 0;
        const list = $("#log-list");
        if (list && scrollToBottom) {
            list.scrollTop = list.scrollHeight;
        }
    }
    syncScrollControls();
}

export function setLogAutoScroll(enabled, scrollToBottom = false) {
    manuallyPaused = !enabled;
    updateLogAutoScroll(enabled, scrollToBottom);
}

let lastRenderedLogKeys = new Set();
let lastRenderedFilter = null;

function logKey(entry, index) {
    return String(entry.id ?? `${entry.time}-${index}`);
}

function scrollAnchor(list, retainedKeys) {
    const top = list.getBoundingClientRect?.().top;
    if (top === undefined) return null;
    for (const row of list.children) {
        if (!retainedKeys.has(row.dataset?.reconcileKey)) continue;
        const rect = row.getBoundingClientRect?.();
        if (rect && rect.bottom > top) return { row, top: rect.top };
    }
    return null;
}

export function renderLogs() {
    const logs = state.snapshot.logs ?? [];
    const errorCount = logs.filter(
        (entry) => entryLevel(entry) === "error",
    ).length;
    const errorBadge = $("#log-error-badge");
    if (errorBadge) {
        errorBadge.textContent = String(errorCount);
        errorBadge.hidden = errorCount === 0;
    }

    const visible = filterLogs(logs, state.logQuery, state.logLevel);
    const countEl = $("#log-count");
    if (countEl) {
        countEl.textContent =
            visible.length === logs.length
                ? `${logs.length} 条记录`
                : `匹配 ${visible.length} / 共 ${logs.length} 条`;
    }

    const list = $("#log-list");
    if (!list) return;

    const filter = JSON.stringify([
        state.logQuery,
        state.logLevel,
        state.logOutputLevel,
    ]);
    const filterChanged = filter !== lastRenderedFilter;
    const keys = new Set(visible.map(logKey));
    const addedCount = filterChanged
        ? 0
        : [...keys].filter((key) => !lastRenderedLogKeys.has(key)).length;
    lastRenderedFilter = filter;
    lastRenderedLogKeys = keys;
    if (filterChanged) state.pendingLogCount = 0;

    if (visible.length === 0) {
        state.pendingLogCount = 0;
        list.replaceChildren(
            emptySmall(
                state.logOutputLevel === "off"
                    ? "日志记录已关闭"
                    : logs.length
                      ? "没有匹配当前条件的活动记录"
                      : "暂无活动日志",
                "terminal",
            ),
        );
        syncScrollControls();
        return;
    }

    const anchor =
        !state.logAutoScroll && !filterChanged
            ? scrollAnchor(list, keys)
            : null;

    reconcileKeyedList(list, visible, logKey, createLogRow, updateLogRow);

    if (state.logAutoScroll) {
        list.scrollTop = list.scrollHeight;
        state.pendingLogCount = 0;
    } else {
        if (anchor) {
            list.scrollTop +=
                anchor.row.getBoundingClientRect().top - anchor.top;
        }
        state.pendingLogCount += addedCount;
    }
    syncScrollControls();
}

export function initLogsView() {
    for (const pill of $$("[data-log-level]")) {
        pill.addEventListener("click", () => {
            state.logLevel = pill.dataset.logLevel || "all";
            for (const item of $$("[data-log-level]")) {
                const active = item.dataset.logLevel === state.logLevel;
                item.classList.toggle("active", active);
                item.setAttribute("aria-pressed", String(active));
            }
            renderLogs();
        });
    }

    $("#toggle-log-scroll")?.addEventListener("click", () => {
        setLogAutoScroll(!state.logAutoScroll, !state.logAutoScroll);
    });

    $("#log-jump-bottom")?.addEventListener("click", () => {
        setLogAutoScroll(true, true);
    });

    const list = $("#log-list");
    list?.addEventListener("scroll", () => {
        const distanceFromBottom =
            list.scrollHeight - list.scrollTop - list.clientHeight;
        if (distanceFromBottom > 48 && state.logAutoScroll) {
            updateLogAutoScroll(false, false);
        } else if (
            distanceFromBottom <= 16 &&
            !state.logAutoScroll &&
            !manuallyPaused
        ) {
            updateLogAutoScroll(true, false);
        }
    });

    $("#copy-logs")?.addEventListener("click", () => {
        const visible = filterLogs(
            state.snapshot.logs ?? [],
            state.logQuery,
            state.logLevel,
        );
        if (visible.length === 0) {
            notify("当前没有可复制的日志。", true);
            return;
        }
        void copyText(
            formatLogsAsText(visible),
            `已复制 ${visible.length} 条日志。`,
        );
    });

    $("#export-logs")?.addEventListener("click", () => {
        const visible = filterLogs(
            state.snapshot.logs ?? [],
            state.logQuery,
            state.logLevel,
        );
        if (visible.length === 0) {
            notify("当前没有可导出的日志。", true);
            return;
        }
        const blob = new Blob([formatLogsAsText(visible) + "\n"], {
            type: "text/plain;charset=utf-8",
        });
        const url = URL.createObjectURL(blob);
        const link = document.createElement("a");
        link.href = url;
        link.download = `ssh-proxy-logs-${new Date().toISOString().slice(0, 19).replace(/:/g, "-")}.txt`;
        link.click();
        window.setTimeout(() => URL.revokeObjectURL(url), 1000);
        notify(`已导出 ${visible.length} 条日志。`);
    });

    syncScrollControls();
}
