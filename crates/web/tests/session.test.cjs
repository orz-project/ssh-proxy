const assert = require("node:assert/strict");
const test = require("node:test");
const { loadModules, installGlobals, resetState } = require("./helpers.cjs");

test("initializes session from #token=, strips fragment, and supports multi-tab exchange", async () => {
    const { api, stateMod } = await loadModules();
    resetState(stateMod);

    const storage1 = new Map();
    const exchanges = [];
    const { location } = installGlobals({
        hash: "#token=cap-abc",
        storage: storage1,
        fetch: async (url, options) => {
            if (url === "/session") {
                exchanges.push(JSON.parse(options.body));
                return new Response(null, { status: 204 });
            }
            throw new Error(`unexpected request: ${url}`);
        },
    });
    await api.initializeSession();
    assert.equal(location.hash, "");
    assert.match(stateMod.state.sessionToken, /^[0-9a-f]{64}$/);
    const tab1Token = stateMod.state.sessionToken;

    // Second tab opens the same #token=cap-abc URL with its own sessionStorage.
    resetState(stateMod);
    const storage2 = new Map();
    installGlobals({
        hash: "#token=cap-abc",
        storage: storage2,
        fetch: async (url, options) => {
            if (url === "/session") {
                exchanges.push(JSON.parse(options.body));
                return new Response(null, { status: 204 });
            }
            throw new Error(`unexpected request: ${url}`);
        },
    });
    await api.initializeSession();
    assert.equal(exchanges.length, 2);
    assert.equal(exchanges[0].capability, "cap-abc");
    assert.equal(exchanges[1].capability, "cap-abc");
    assert.notEqual(exchanges[0].token, exchanges[1].token);
    assert.notEqual(stateMod.state.sessionToken, tab1Token);
});

test("authentication disabled omits session token and unauthenticated URL fails", async () => {
    const { api, stateMod } = await loadModules();
    resetState(stateMod);

    installGlobals({ authentication: "disabled" });
    await api.initializeSession();
    assert.equal(stateMod.state.sessionToken, null);

    resetState(stateMod);
    installGlobals({ authentication: "required" });
    await assert.rejects(api.initializeSession(), /完整地址/);
    assert.equal(stateMod.state.sessionToken, null);
});

test("reload exchanges an evicted session token again using its saved capability", async () => {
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
    installGlobals({
        storage,
        fetch: async (url, options) => {
            calls.push(url);
            if (url === "/api/tasks") {
                return new Response(null, { status: 403 });
            }
            assert.equal(url, "/session");
            assert.deepEqual(JSON.parse(options.body), {
                capability: session.capability,
                token: session.token,
            });
            return new Response(null, { status: 204 });
        },
    });
    await api.initializeSession();
    assert.deepEqual(calls, ["/api/tasks", "/session"]);
    assert.equal(stateMod.state.sessionToken, session.token);
    assert.equal(
        JSON.parse(storage.get(api.SESSION_STORAGE_KEY)).authenticated,
        true,
    );
});

test("an API action renews an evicted session and retries the action once", async () => {
    const { api, stateMod } = await loadModules();
    resetState(stateMod);
    const session = {
        capability: "cap-abc",
        token: "a".repeat(64),
        authenticated: true,
    };
    const calls = [];
    installGlobals({
        storage: new Map([[api.SESSION_STORAGE_KEY, JSON.stringify(session)]]),
        fetch: async (url, options) => {
            calls.push([url, options.method]);
            return new Response(null, {
                status: calls.length <= 2 ? 403 : 204,
            });
        },
    });
    stateMod.state.sessionToken = session.token;
    await api.request("/api/tasks/web-1", { method: "DELETE" });
    assert.deepEqual(calls, [
        ["/api/tasks/web-1", "DELETE"],
        ["/api/tasks", "GET"],
        ["/session", "POST"],
        ["/api/tasks/web-1", "DELETE"],
    ]);
});

test("storage restrictions and corrupt tokens do not break bootstrap from a complete URL", async () => {
    const { api, stateMod } = await loadModules();
    for (const corrupt of [false, true]) {
        resetState(stateMod);
        let exchanged;
        installGlobals({
            hash: "#token=cap-abc",
            storage: corrupt
                ? new Map([
                      [
                          api.SESSION_STORAGE_KEY,
                          JSON.stringify({
                              capability: "cap-abc",
                              token: "broken",
                          }),
                      ],
                  ])
                : new Map(),
            fetch: async (url, options) => {
                if (url === "/session") exchanged = JSON.parse(options.body);
                return new Response(null, { status: 204 });
            },
        });
        sessionStorage.setItem = () => {
            throw new Error("storage disabled");
        };
        if (!corrupt)
            sessionStorage.getItem = () => {
                throw new Error("storage disabled");
            };
        await api.initializeSession();
        assert.match(exchanged.token, /^[0-9a-f]{64}$/);
        assert.equal(stateMod.state.session.authenticated, true);
        // Renewal in the same page still works without sessionStorage or a fragment.
        sessionStorage.getItem = () => {
            throw new Error("storage disabled");
        };
        await api.initializeSession();
        assert.equal(stateMod.state.sessionToken, exchanged.token);
    }
});
