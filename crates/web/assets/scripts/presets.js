export const PRESETS_STORAGE_KEY = "ssh-proxy-presets-v2";
export const MAX_PRESETS = 32;

let memoryPresets = [];
let memoryOnly = false;

function clonePreset(preset) {
    return { ...preset };
}

function normalizePreset(raw) {
    if (!raw || typeof raw !== "object") return null;
    const name = String(raw.name ?? "").trim();
    const relay = String(raw.relay ?? "").trim();
    if (!name || !relay) return null;
    const operation = raw.operation === "publish" ? "publish" : "connect";
    const id =
        String(raw.id ?? "").trim() ||
        `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
    const portOrNull = (value) =>
        Number.isInteger(value) && value >= 1 && value <= 65535 ? value : null;
    const timeoutOrNull = (value) =>
        Number.isInteger(value) && value >= 1 && value <= 300 ? value : null;
    const host =
        operation === "publish"
            ? String(raw.target_host ?? "127.0.0.1").trim() || "127.0.0.1"
            : String(raw.local_host ?? "127.0.0.1").trim() || "127.0.0.1";
    const port =
        operation === "publish"
            ? portOrNull(raw.target_port)
            : portOrNull(raw.local_port);

    return {
        id,
        name: name.slice(0, 64),
        operation,
        relay,
        ssh_port: portOrNull(raw.ssh_port),
        ssh_user: raw.ssh_user ? String(raw.ssh_user).trim() : null,
        auth: ["Auto", "Key", "Agent", "Password"].includes(raw.auth)
            ? raw.auth
            : "Auto",
        identity: raw.identity ? String(raw.identity).trim() : null,
        known_hosts: raw.known_hosts ? String(raw.known_hosts).trim() : null,
        ...(operation === "publish"
            ? { target_host: host, target_port: port }
            : { local_host: host, local_port: port }),
        relay_port: portOrNull(raw.relay_port),
        device: String(raw.device ?? "").trim() || "device",
        agent_path: raw.agent_path ? String(raw.agent_path).trim() : null,
        agent_path_explicit: Boolean(raw.agent_path_explicit && raw.agent_path),
        connect_timeout_secs: timeoutOrNull(raw.connect_timeout_secs),
        updatedAt: Number.isFinite(raw.updatedAt) ? raw.updatedAt : Date.now(),
    };
}

function writePresets(list) {
    memoryPresets = list.map(clonePreset);
    try {
        if (!window.localStorage) throw new Error("storage unavailable");
        window.localStorage.setItem(
            PRESETS_STORAGE_KEY,
            JSON.stringify(memoryPresets),
        );
        memoryOnly = false;
    } catch {
        memoryOnly = true;
    }
}

export function loadPresets() {
    if (memoryOnly) return memoryPresets.map(clonePreset);
    let raw = null;
    try {
        raw = window.localStorage?.getItem(PRESETS_STORAGE_KEY) ?? null;
    } catch {
        return memoryPresets.map(clonePreset);
    }
    if (!raw) {
        return memoryPresets.map(clonePreset);
    }
    try {
        const parsed = JSON.parse(raw);
        if (!Array.isArray(parsed)) return [];
        const normalized = parsed
            .map(normalizePreset)
            .filter(Boolean)
            .slice(0, MAX_PRESETS);
        memoryPresets = normalized.map(clonePreset);
        return normalized;
    } catch {
        return [];
    }
}

export function savePreset(input) {
    const candidate = normalizePreset({
        ...input,
        updatedAt: Date.now(),
    });
    if (!candidate) {
        throw new Error("请填写预设名称和 SSH 主机地址。");
    }
    const existing = loadPresets().filter(
        (item) =>
            item.id !== candidate.id &&
            item.name.toLocaleLowerCase() !==
                candidate.name.toLocaleLowerCase(),
    );
    const next = [candidate, ...existing].slice(0, MAX_PRESETS);
    writePresets(next);
    return next;
}

export function deletePreset(id) {
    const next = loadPresets().filter((item) => item.id !== id);
    writePresets(next);
    return next;
}

export function presetSummary(preset) {
    if (!preset) return "";
    const rawHost =
        preset.operation === "publish" ? preset.target_host : preset.local_host;
    const rawPort =
        preset.operation === "publish" ? preset.target_port : preset.local_port;
    const host = rawHost?.includes(":")
        ? `[${rawHost}]`
        : rawHost || "127.0.0.1";
    const endpoint = rawPort ? `${host}:${rawPort}` : host;
    const relayEndpoint = preset.relay_port ? `:${preset.relay_port}` : "—";
    const arrow = preset.operation === "publish" ? "→" : "←";
    return `${preset.relay} · ${endpoint} ${arrow} ${relayEndpoint}`;
}

export function clearPresetsCache() {
    memoryPresets = [];
    memoryOnly = false;
}
