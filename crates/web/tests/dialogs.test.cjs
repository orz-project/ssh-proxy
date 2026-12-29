const assert = require("node:assert/strict");
const test = require("node:test");
const { loadModules, installGlobals, resetState } = require("./helpers.cjs");

test("agent install dialog sends decision for its own task request", async () => {
    const { stateMod, dialogs } = await loadModules();
    for (const decision of ["install", "cancel"]) {
        resetState(stateMod);
        const responses = [];
        const controls = new Map();
        function element() {
            const listeners = new Map();
            return {
                addEventListener: (name, handler) =>
                    listeners.set(name, handler),
                removeEventListener: (name) => listeners.delete(name),
                fire: (name) => listeners.get(name)?.({ preventDefault() {} }),
                append() {},
                replaceChildren() {},
                reset() {},
                focus() {},
                showModal() {
                    this.open = true;
                },
                close() {
                    this.open = false;
                    this.fire("close");
                },
            };
        }
        function control(selector) {
            if (!controls.has(selector)) controls.set(selector, element());
            return controls.get(selector);
        }
        installGlobals({
            createElement: element,
            querySelector: control,
            fetch: async (url, options) => {
                assert.equal(url, "/api/tasks/web-17/auth");
                assert.equal(options.method, "POST");
                responses.push(JSON.parse(options.body));
                return new Response(null, { status: 204 });
            },
        });
        stateMod.state.snapshot.tasks = [
            {
                id: "web-17",
                active: true,
                auth: {
                    request_id: 23,
                    prompt: {
                        AgentInstall: {
                            host: "relay.example",
                            path: "/home/alice/.ssh-proxy/bin/ssh-proxy-agent",
                        },
                    },
                },
            },
        ];
        dialogs.showPendingAuth();
        assert.equal(control("#auth-dialog").open, true);
        assert.match(control("#auth-title").textContent, /安装中继代理/);
        assert.match(control("#auth-copy").textContent, /relay\.example/);
        if (decision === "install") await control("#auth-form").fire("submit");
        else await control("#auth-cancel").fire("click");
        assert.equal(control("#auth-dialog").open, false);
        assert.deepEqual(responses, [
            { request_id: 23, response: { type: decision } },
        ]);
    }
});

test("a delayed auth response preserves the next task's install dialog", async () => {
    const { stateMod, dialogs } = await loadModules();
    for (const decision of ["install", "cancel"]) {
        resetState(stateMod);
        const controls = new Map();
        function element() {
            const listeners = new Map();
            return {
                addEventListener(name, handler, options) {
                    listeners.set(name, { handler, once: options?.once });
                },
                removeEventListener(name) {
                    listeners.delete(name);
                },
                fire(name) {
                    const listener = listeners.get(name);
                    if (listener?.once) listeners.delete(name);
                    return listener?.handler({ preventDefault() {} });
                },
                append() {},
                replaceChildren() {},
                reset() {},
                focus() {},
                showModal() {
                    this.open = true;
                },
                close() {
                    if (!this.open) return;
                    this.open = false;
                    this.fire("close");
                },
            };
        }
        function control(selector) {
            if (!controls.has(selector)) controls.set(selector, element());
            return controls.get(selector);
        }
        let finishRequest;
        installGlobals({
            createElement: element,
            querySelector: control,
            fetch: async () =>
                new Promise((resolve) => {
                    finishRequest = () =>
                        resolve(new Response(null, { status: 204 }));
                }),
        });
        const tasks = [1, 2].map((number) => ({
            id: `web-${number}`,
            active: true,
            auth: {
                request_id: number,
                prompt: {
                    AgentInstall: {
                        host: `relay-${number}.example`,
                        path: "/home/alice/.ssh-proxy/bin/ssh-proxy-agent",
                    },
                },
            },
        }));
        stateMod.state.snapshot.tasks = tasks;
        dialogs.showPendingAuth();
        const pending =
            decision === "install"
                ? control("#auth-form").fire("submit")
                : control("#auth-cancel").fire("click");

        // SSE can clear the first request before its HTTP response arrives.
        tasks[0].auth = null;
        dialogs.syncAuthDialogWithTasks(tasks);
        assert.equal(stateMod.state.authentication.taskId, "web-2");
        assert.equal(control("#auth-dialog").open, true);

        finishRequest();
        await pending;
        assert.equal(stateMod.state.authentication.taskId, "web-2");
        assert.equal(control("#auth-dialog").open, true);
        assert.match(control("#auth-copy").textContent, /relay-2\.example/);
    }
});
