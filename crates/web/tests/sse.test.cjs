const assert = require("node:assert/strict");
const test = require("node:test");
const { loadModules, installGlobals, resetState } = require("./helpers.cjs");

test("SSE parses split UTF-8, CRLF, multiline data, keep-alive comments, and delta events", async () => {
    const { api } = await loadModules();
    const events = [];
    const text =
        ': keep-alive\r\n\r\nevent: snapshot\r\ndata: {"tasks":[],\r\ndata: "logs":[{"id":1,"message":"连接中"}]}\r\n\r\n' +
        'event: task_upsert\ndata: {"id":"web-2","status":"运行中"}\n\n' +
        "event: logs_clear\ndata: {}\n\n";
    const bytes = new TextEncoder().encode(text);
    const decoder = new TextDecoder();
    let buffer = "";
    for (const byte of bytes) {
        buffer = api.parseSseEvents(
            buffer + decoder.decode(Uint8Array.of(byte), { stream: true }),
            (name, data) => events.push({ name, data: JSON.parse(data) }),
        );
    }
    assert.deepEqual(events, [
        {
            name: "snapshot",
            data: { tasks: [], logs: [{ id: 1, message: "连接中" }] },
        },
        { name: "task_upsert", data: { id: "web-2", status: "运行中" } },
        { name: "logs_clear", data: {} },
    ]);
});

test("live SSE recovers a session evicted by another browser tab", async () => {
    const { api, stateMod } = await loadModules();
    resetState(stateMod);
    const session = {
        capability: "cap-abc",
        token: "a".repeat(64),
        authenticated: true,
    };
    const storage = new Map([
        [api.SESSION_STORAGE_KEY, JSON.stringify(session)],
    ]);
    const calls = [];
    let finishStream;
    let notifyConnected;
    const connected = new Promise((resolve) => {
        notifyConnected = resolve;
    });
    installGlobals({
        storage,
        fetch: async (url) => {
            calls.push(url);
            if (calls.length <= 2) return new Response(null, { status: 403 });
            if (url === "/session") return new Response(null, { status: 204 });
            return new Response(
                new ReadableStream({
                    start(controller) {
                        finishStream = () => controller.close();
                    },
                }),
                { headers: { "Content-Type": "text/event-stream" } },
            );
        },
    });
    const stop = api.connectEvents({}, (online) => {
        if (online) notifyConnected();
    });
    await connected;
    assert.deepEqual(calls, [
        "/api/events",
        "/api/tasks",
        "/session",
        "/api/events",
    ]);
    stop();
    finishStream();
});

test("stopping SSE cancels a pending reconnect and prevents its callback from fetching", async () => {
    const { api, stateMod } = await loadModules();
    resetState(stateMod);
    let fetches = 0;
    installGlobals({
        fetch: async () => {
            fetches += 1;
            return new Response(null, { status: 500 });
        },
    });
    let reconnect;
    let timerCleared = false;
    let notifyScheduled;
    const scheduled = new Promise((resolve) => {
        notifyScheduled = resolve;
    });
    window.setTimeout = (callback) => {
        reconnect = callback;
        notifyScheduled();
        return 7;
    };
    window.clearTimeout = (id) => {
        timerCleared = id === 7;
    };
    const stop = api.connectEvents({});
    await scheduled;
    stop();
    await reconnect();
    assert.equal(timerCleared, true);
    assert.equal(fetches, 1);
});

test("SSE reports a permanently invalid session without an endless reconnect", async () => {
    const { api, stateMod } = await loadModules();
    resetState(stateMod);
    const session = {
        capability: "old-capability",
        token: "a".repeat(64),
        authenticated: true,
    };
    installGlobals({
        storage: new Map([[api.SESSION_STORAGE_KEY, JSON.stringify(session)]]),
        fetch: async () => new Response(null, { status: 403 }),
    });
    let scheduled = false;
    window.setTimeout = () => {
        scheduled = true;
    };
    let reportFailure;
    const failed = new Promise((resolve) => {
        reportFailure = resolve;
    });
    const stop = api.connectEvents({}, (online, error) => {
        if (!online && error) reportFailure(error);
    });
    assert.equal((await failed).status, 403);
    assert.equal(scheduled, false);
    stop();
});

test("a failing SSE consumer cancels its reader before reconnecting", async () => {
    const { api, stateMod } = await loadModules();
    resetState(stateMod);
    let notifyCancelled;
    const cancelled = new Promise((resolve) => {
        notifyCancelled = resolve;
    });
    installGlobals({
        fetch: async () =>
            new Response(
                new ReadableStream({
                    start(controller) {
                        controller.enqueue(
                            new TextEncoder().encode(
                                'event: snapshot\ndata: {"tasks":[],"logs":[]}\n\n',
                            ),
                        );
                    },
                    cancel() {
                        notifyCancelled();
                    },
                }),
                { headers: { "Content-Type": "text/event-stream" } },
            ),
    });
    const stop = api.connectEvents({
        onEvent() {
            throw new Error("render failed");
        },
    });
    await cancelled;
    stop();
});
