export const LOG_LIMIT = 200;

export const state = {
    activePage: "connections",
    workbenchTab: "connect",
    snapshot: { tasks: [], logs: [] },
    sshHosts: [],
    sshHostsWarning: null,
    presets: [],
    expandedTasks: new Map(),
    authentication: null,
    shownInstallPrompts: new Map(),
    sessionToken: null,
    session: null,
    taskFilter: "all",
    logQuery: "",
    logLevel: "all",
    logOutputLevel: "info",
    logAutoScroll: true,
    pendingLogCount: 0,
};

export function applySnapshot(snapshot) {
    const tasks = Array.isArray(snapshot?.tasks) ? snapshot.tasks : [];
    const logs = Array.isArray(snapshot?.logs) ? snapshot.logs : [];
    // The server applies startup overrides and filters both history and live logs.
    state.logOutputLevel = snapshot?.log_level ?? "info";
    state.snapshot = {
        tasks: [...tasks],
        logs: logs.slice(-LOG_LIMIT),
    };
}

export function applyTaskUpsert(task) {
    if (!task?.id) return;
    const tasks = state.snapshot.tasks;
    const index = tasks.findIndex((existing) => existing.id === task.id);
    if (index >= 0) {
        tasks[index] = task;
    } else {
        tasks.unshift(task);
    }
}

export function applyTaskRemove(id) {
    if (!id) return;
    state.expandedTasks.delete(id);
    state.snapshot.tasks = state.snapshot.tasks.filter(
        (existing) => existing.id !== id,
    );
}

export function applyLogAppend(entry) {
    if (!entry) return;
    const logs = state.snapshot.logs;
    if (
        entry.id !== undefined &&
        logs.some((existing) => existing.id === entry.id)
    ) {
        return;
    }
    logs.push(entry);
    if (logs.length > LOG_LIMIT) {
        logs.splice(0, logs.length - LOG_LIMIT);
    }
}

export function applyLogsClear() {
    state.snapshot.logs = [];
}
