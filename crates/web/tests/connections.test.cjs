const assert = require("node:assert/strict");
const test = require("node:test");
const {
    assetUrl,
    loadModules,
    installGlobals,
    resetState,
} = require("./helpers.cjs");

test("stopping a listed session uses its original SSH options after the form changes", async () => {
    const { connections } = await loadModules();
    const controls = new Map();
    const control = (selector) => {
        if (!controls.has(selector)) {
            const listeners = new Map();
            controls.set(selector, {
                value: "",
                validity: { badInput: false },
                get valueAsNumber() {
                    return Number(this.value);
                },
                addEventListener: (name, handler) =>
                    listeners.set(name, handler),
                removeEventListener: (name) => listeners.delete(name),
                fire: (name) => listeners.get(name)?.({ preventDefault() {} }),
                showModal() {
                    control("#confirm-form").fire("submit");
                },
                close() {},
                append() {},
            });
        }
        return controls.get(selector);
    };
    const requests = [];
    installGlobals({
        querySelector: control,
        fetch: async (url, options) => {
            assert.equal(url, "/api/tasks");
            requests.push(JSON.parse(options.body));
            return new Response(null, { status: 202 });
        },
    });
    control("#relay-host").value = "other-relay";
    control("#relay-identity").value = "other-key";
    control("#relay-auth").value = "Auto";
    const original = {
        relay: "office-alias-with-proxyjump",
        ssh_port: 2222,
        ssh_user: "alice",
        auth: "Key",
        identity: "office-key",
        known_hosts: "office-hosts",
        connect_timeout_secs: 30,
        relay_port: null,
    };
    await connections.startOperation(
        "kill",
        { childNodes: [], replaceChildren() {} },
        {
            overrideTarget: { scope: "session", session_id: "sess-original" },
            connectionOptions: original,
        },
    );
    assert.equal(requests.length, 1);
    for (const [key, value] of Object.entries(original)) {
        assert.equal(requests[0][key], value);
    }
    assert.deepEqual(requests[0].kill_target, {
        scope: "session",
        session_id: "sess-original",
    });
});

test("SSH alias leaves optional connection fields unset and validates operations + kill target", async () => {
    const { connections } = await loadModules();
    const fields = new Map();
    const field = (selector) => {
        if (!fields.has(selector)) {
            fields.set(selector, {
                value: "",
                hidden: false,
                disabled: false,
                readOnly: false,
                validity: { badInput: false },
                get valueAsNumber() {
                    return Number(this.value);
                },
            });
        }
        return fields.get(selector);
    };
    installGlobals({
        querySelector: field,
        querySelectorAll: (selector) => [field(selector)],
    });

    connections.showConnection({
        relay: "office",
        auth: "Auto",
        local_host: "127.0.0.1",
        agent_path: "ssh-proxy-agent",
        device: "desktop",
    });
    const connection = connections.readConnection("list");
    connections.validateConnection("list", connection);
    assert.equal(connection.relay, "office");
    assert.equal(connection.ssh_port, null);
    assert.equal(connection.ssh_user, null);
    assert.equal(connection.identity, null);
    assert.equal(connection.known_hosts, null);
    assert.equal(connection.connect_timeout_secs, null);
    assert.equal("agent_path" in connection, false);
    assert.throws(() => connections.resolveKillTarget(connection), /中继端口/);
    assert.deepEqual(
        connections.resolveKillTarget(connection, { scope: "all" }),
        { scope: "all" },
    );

    field("#proxy-port").value = "9000";
    const portConnection = connections.readConnection("kill");
    assert.deepEqual(connections.resolveKillTarget(portConnection), {
        scope: "relay_port",
        relay_port: 9000,
    });
    assert.throws(
        () =>
            connections.validateConnection(
                "connect",
                connections.readConnection("connect"),
            ),
        /端口/,
    );
});

test("settings reject invalid retry values before serializing NaN to null", async () => {
    const { readSettings } = await import(
        assetUrl("scripts/views/settings.js")
    );
    const fields = new Map();
    const field = (selector) => {
        if (!fields.has(selector))
            fields.set(selector, {
                value: "",
                valueAsNumber: NaN,
                checked: false,
            });
        return fields.get(selector);
    };
    installGlobals({ querySelector: field });
    field("#web-port").valueAsNumber = 8787;
    field("#web-host").value = "127.0.0.1";
    field("#retry").value = "count";
    field("#retry-delay").value = "seconds";
    field("#retry-seconds").valueAsNumber = 1;
    for (const value of [NaN, -1, 0.5, 4294967296]) {
        field("#retry-count").valueAsNumber = value;
        assert.throws(readSettings, /重试次数/);
    }
    field("#retry-count").valueAsNumber = 0;
    for (const value of [NaN, 0, 0.5, 4294967296]) {
        field("#retry-seconds").valueAsNumber = value;
        assert.throws(readSettings, /等待秒数/);
    }
    field("#retry-seconds").valueAsNumber = 4294967295;
    assert.equal(readSettings().retry, 0);
    assert.equal(readSettings().retry_delay, 4294967295);
});

test("service role labels follow explicit publish or connect selection", async () => {
    const { connections } = await loadModules();
    const fields = new Map();
    const field = (selector) => {
        if (!fields.has(selector))
            fields.set(selector, { value: "", textContent: "" });
        return fields.get(selector);
    };
    installGlobals({ querySelector: field });
    field("#service-role").value = "publish";
    connections.updateServiceRole();
    assert.equal(field("#connection-submit-label").textContent, "发布服务");
    assert.equal(field("#target-address-label").textContent, "本地服务地址");
    field("#service-role").value = "connect";
    connections.updateServiceRole();
    assert.equal(field("#target-address-label").textContent, "本地监听地址");
    assert.equal(field("#connection-submit-label").textContent, "访问服务");
});

test("the tools scene disables implicit tunnel submission and never starts the hidden publish role", async () => {
    const { connections, stateMod } = await loadModules();
    const fields = new Map();
    const field = (selector) => {
        if (!fields.has(selector)) fields.set(selector, { value: "" });
        return fields.get(selector);
    };
    installGlobals({ querySelector: field });
    connections.setWorkbenchTab("publish");
    assert.equal(field("#service-role").value, "publish");
    connections.setWorkbenchTab("tools");
    assert.equal(field("#connection-submit").disabled, true);
    await connections.startOperation("publish", { type: "submit" });
    assert.equal(stateMod.state.workbenchTab, "tools");
    connections.setWorkbenchTab("connect");
    assert.equal(field("#connection-submit").disabled, false);
});

test("refilling task or preset paths does not turn them into read-only launch defaults", async () => {
    const { connections } = await loadModules();
    const fields = new Map();
    const field = (selector) => {
        if (!fields.has(selector)) fields.set(selector, { value: "" });
        return fields.get(selector);
    };
    installGlobals({ querySelector: field });
    const options = {
        relay: "office",
        identity: "/old/private-key",
        known_hosts: "/old/known-hosts",
    };
    connections.showConnection(options);
    assert.equal(field("#relay-identity").readOnly, true);
    assert.equal(field("#known-hosts").readOnly, true);
    connections.applyConnectionOptions({
        ...options,
        identity: "/preset/private-key",
    });
    assert.equal(field("#relay-identity").readOnly, true);
    assert.equal(field("#relay-identity").value, options.identity);

    connections.showConnection({ relay: "office" });
    connections.applyConnectionOptions(options);
    assert.equal(field("#relay-identity").value, options.identity);
    assert.equal(field("#relay-identity").readOnly, false);
    assert.equal(field("#known-hosts").readOnly, false);
});

test("the workbench waits for authentication/defaults and remains usable when defaults fail", async () => {
    const html = require("node:fs").readFileSync(
        new URL(assetUrl("index.html")),
        "utf8",
    );
    assert.match(html, /<form\b[^>]*id="connection-form"[^>]*\binert\b/);
    const { stateMod, connections } = await loadModules();
    for (const defaultsFail of [false, true]) {
        resetState(stateMod);
        const controls = new Map();
        function node() {
            const listeners = new Map();
            return {
                value: "",
                children: [],
                dataset: {},
                classList: { toggle() {} },
                validity: { badInput: false },
                get childNodes() {
                    return this.children;
                },
                get valueAsNumber() {
                    return Number(this.value);
                },
                addEventListener: (name, handler) =>
                    listeners.set(name, handler),
                removeEventListener: (name) => listeners.delete(name),
                fire: (name) => listeners.get(name)?.({ preventDefault() {} }),
                append(...children) {
                    this.children.push(...children);
                },
                replaceChildren(...children) {
                    this.children = children;
                },
                setAttribute() {},
                removeAttribute() {},
                querySelector: () => null,
                querySelectorAll: () => [],
                focus() {},
            };
        }
        const control = (selector) => {
            if (!controls.has(selector)) controls.set(selector, node());
            return controls.get(selector);
        };
        let finishAuthentication;
        let finishDefaults;
        const started = [];
        installGlobals({
            hash: `#token=${"a".repeat(64)}`,
            local: new Map([
                [
                    "ssh-proxy-presets-v2",
                    JSON.stringify([
                        {
                            name: "office",
                            relay: "office",
                            local_port: 8080,
                            relay_port: 9000,
                        },
                    ]),
                ],
            ]),
            createElement: node,
            querySelector: (selector) => {
                if (selector === 'meta[name="ssh-proxy-authentication"]') {
                    return { content: "required" };
                }
                return control(selector);
            },
            fetch: async (url, options) => {
                if (url === "/session") {
                    return new Promise((resolve) => {
                        finishAuthentication = () =>
                            resolve(new Response(null, { status: 204 }));
                    });
                }
                if (url === "/api/defaults") {
                    return new Promise((resolve) => {
                        finishDefaults = () =>
                            resolve(
                                defaultsFail
                                    ? new Response("defaults failed", {
                                          status: 500,
                                      })
                                    : Response.json({ relay: "launch-relay" }),
                            );
                    });
                }
                if (url === "/api/config") {
                    return Response.json({
                        log_level: "info",
                        retry: "always",
                        retry_delay: "exponential",
                        web_port: 8787,
                    });
                }
                if (url === "/api/ssh-hosts")
                    return Response.json({ hosts: [] });
                if (url === "/api/tasks") {
                    if (options.method === "POST") {
                        started.push(JSON.parse(options.body));
                        return new Response(null, { status: 202 });
                    }
                    return Response.json({ tasks: [], logs: [] });
                }
                if (url === "/api/events") {
                    return new Response(null, { status: 403 });
                }
                throw new Error(`unexpected request ${url}`);
            },
        });
        window.addEventListener = () => {};
        window.scrollTo = () => {};

        await import(
            `${assetUrl("scripts/app.js")}?defaultsFail=${defaultsFail}`
        );
        await new Promise(setImmediate);
        assert.equal(control("#connection-form").inert, true);
        assert.equal(control("#preset-list").children.length, 0);
        assert.equal(finishDefaults, undefined);

        finishAuthentication();
        await new Promise(setImmediate);
        assert.equal(control("#connection-form").inert, true);
        assert.equal(control("#preset-list").children.length, 0);

        finishDefaults();
        await new Promise(setImmediate);
        assert.equal(control("#connection-form").inert, false);
        assert.equal(
            control("#relay-host").value,
            defaultsFail ? "" : "launch-relay",
        );
        const preset = control("#preset-list").children[0];
        preset.children[1].children[0].fire("click");
        assert.equal(control("#relay-host").value, "office");
        await new Promise(setImmediate);
        assert.equal(control("#relay-host").value, "office");
        await connections.startOperation(
            "connect",
            control("#connection-submit"),
        );
        assert.equal(started[0].relay, "office");
        assert.equal(started[0].local_port, 8080);
        assert.equal(started[0].relay_port, 9000);
    }
});
