import { state } from "./state.js";

export const SESSION_STORAGE_KEY = "ssh-proxy-session";

function saveSession(session) {
    state.session = session;
    // Cookie/storage restrictions must not make an otherwise valid tab unusable.
    try {
        sessionStorage.setItem(SESSION_STORAGE_KEY, JSON.stringify(session));
    } catch {
        // The current page can still authenticate; a reload needs the original URL.
    }
}

export function fetchFromServer(path, { method = "GET", body, signal } = {}) {
    const options = {
        method,
        credentials: "omit",
        mode: "same-origin",
        redirect: "error",
        headers: {},
        signal,
    };
    if (state.sessionToken) {
        options.headers.Authorization = `Bearer ${state.sessionToken}`;
    }
    if (body !== undefined) {
        options.headers["Content-Type"] = "application/json";
        options.body = JSON.stringify(body);
    }
    return fetch(path, options);
}

export async function request(path, options, recoverSession = true) {
    const response = await fetchFromServer(path, options);
    if (
        response.status === 403 &&
        recoverSession &&
        state.sessionToken &&
        path.startsWith("/api/")
    ) {
        await initializeSession();
        return request(path, options, false);
    }
    if (!response.ok) {
        const message =
            (await response.text()).trim() || `请求失败（${response.status}）`;
        const error = new Error(message);
        error.status = response.status;
        throw error;
    }
    const contentType = response.headers.get("Content-Type") ?? "";
    return contentType.includes("application/json")
        ? response.json()
        : response.text();
}

export async function initializeSession() {
    const capability = window.location.hash.startsWith("#token=")
        ? window.location.hash.slice("#token=".length)
        : null;
    if (capability) {
        window.history.replaceState(
            null,
            "",
            window.location.pathname + window.location.search,
        );
    }
    const authMeta = document.querySelector(
        'meta[name="ssh-proxy-authentication"]',
    );
    if (authMeta?.content === "disabled") {
        state.sessionToken = null;
        return;
    }
    let session = state.session;
    try {
        session =
            JSON.parse(sessionStorage.getItem(SESSION_STORAGE_KEY) ?? "null") ??
            session;
    } catch {
        // Keep the in-memory session when storage is unavailable.
    }
    if (
        session &&
        (typeof session.capability !== "string" ||
            !/^[0-9a-f]{64}$/i.test(session.token ?? ""))
    ) {
        session = null;
    }
    if (capability) {
        if (session?.authenticated && session.capability !== capability) {
            state.sessionToken = session.token;
            try {
                await request("/api/tasks", undefined, false);
                return;
            } catch (error) {
                if (error.status !== 403) throw error;
            }
        }
        if (session?.capability !== capability) {
            const bytes = crypto.getRandomValues(new Uint8Array(32));
            session = {
                capability,
                token: [...bytes]
                    .map((byte) => byte.toString(16).padStart(2, "0"))
                    .join(""),
                authenticated: false,
            };
        }
        saveSession(session);
    }
    if (!session?.token) {
        throw new Error(
            "请使用 ssh-proxy web 启动时显示的完整地址打开控制台。",
        );
    }
    state.sessionToken = session.token;
    if (session.authenticated) {
        try {
            await request("/api/tasks", undefined, false);
            return;
        } catch (error) {
            if (error.status !== 403) throw error;
            session.authenticated = false;
        }
    }
    if (!session.authenticated) {
        try {
            await request("/session", {
                method: "POST",
                body: { capability: session.capability, token: session.token },
            });
        } catch (error) {
            try {
                await request("/api/tasks", undefined, false);
            } catch {
                throw error;
            }
        }
        session.authenticated = true;
        saveSession(session);
    }
}

export function parseSseEvents(buffer, onEvent) {
    let eventName = "";
    let data = [];
    let start = 0;
    let consumed = 0;
    while (true) {
        const end = buffer.indexOf("\n", start);
        if (end < 0) break;
        const line = buffer.slice(start, end).replace(/\r$/, "");
        start = end + 1;
        if (line === "") {
            if (eventName && data.length > 0) {
                onEvent(eventName, data.join("\n"));
            }
            eventName = "";
            data = [];
            consumed = start;
        } else if (line.startsWith("event:")) {
            eventName = line.slice(6).replace(/^ /, "");
        } else if (line.startsWith("data:")) {
            data.push(line.slice(5).replace(/^ /, ""));
        }
    }
    return buffer.slice(consumed);
}

export function connectEvents(handlers, onConnectionChange) {
    const controller = new AbortController();
    let reconnectTimer;
    const run = async () => {
        if (controller.signal.aborted) return;
        try {
            let response = await fetchFromServer("/api/events", {
                signal: controller.signal,
            });
            if (response.status === 403) {
                await initializeSession();
                if (controller.signal.aborted) return;
                response = await fetchFromServer("/api/events", {
                    signal: controller.signal,
                });
            }
            if (!response.ok || !response.body) {
                const error = new Error(`请求失败（${response.status}）`);
                error.status = response.status;
                throw error;
            }
            onConnectionChange?.(true);
            const reader = response.body.getReader();
            const decoder = new TextDecoder();
            let remainder = "";
            let exhausted = false;
            try {
                while (true) {
                    const { value, done } = await reader.read();
                    if (done) {
                        exhausted = true;
                        break;
                    }
                    remainder = parseSseEvents(
                        remainder + decoder.decode(value, { stream: true }),
                        (eventName, raw) => {
                            let parsed = null;
                            try {
                                parsed = JSON.parse(raw);
                            } catch {
                                handlers.onParseError?.(eventName);
                                return;
                            }
                            handlers.onEvent?.(eventName, parsed);
                        },
                    );
                }
            } finally {
                if (!exhausted) await reader.cancel().catch(() => {});
                reader.releaseLock();
            }
        } catch (error) {
            if (controller.signal.aborted) return;
            if (error.status === 403) {
                onConnectionChange?.(false, error);
                return;
            }
        }
        if (controller.signal.aborted) return;
        onConnectionChange?.(false);
        reconnectTimer = window.setTimeout(run, 2000);
    };
    void run();
    return () => {
        controller.abort();
        window.clearTimeout(reconnectTimer);
    };
}
