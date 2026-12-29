const assert = require("node:assert/strict");
const test = require("node:test");
const { assetUrl, loadModules, installGlobals } = require("./helpers.cjs");

test("reconcileKeyedList preserves DOM node identity across updates, reorders, and removals", async () => {
    const { dom } = await loadModules();

    class FakeNode {
        constructor(id) {
            this.id = id;
            this.dataset = {};
            this.children = [];
            this.parent = null;
        }
        get firstElementChild() {
            return this.children[0] ?? null;
        }
        get nextElementSibling() {
            if (!this.parent) return null;
            const idx = this.parent.children.indexOf(this);
            return this.parent.children[idx + 1] ?? null;
        }
        insertBefore(node, ref) {
            if (node.parent) node.remove();
            node.parent = this;
            if (!ref) {
                this.children.push(node);
                return;
            }
            const idx = this.children.indexOf(ref);
            this.children.splice(idx < 0 ? this.children.length : idx, 0, node);
        }
        remove() {
            if (!this.parent) return;
            const idx = this.parent.children.indexOf(this);
            if (idx >= 0) this.parent.children.splice(idx, 1);
            this.parent = null;
        }
    }

    const container = new FakeNode("root");
    const placeholder = new FakeNode("empty");
    container.insertBefore(placeholder, null);

    dom.reconcileKeyedList(
        container,
        [
            { id: "t1", status: "a" },
            { id: "t2", status: "b" },
        ],
        (item) => item.id,
        (item) => new FakeNode(item.id),
        (node, item) => {
            node.status = item.status;
        },
    );
    assert.deepEqual(
        container.children.map((c) => `${c.id}:${c.status}`),
        ["t1:a", "t2:b"],
    );
    const nodeT1 = container.children[0];
    const nodeT2 = container.children[1];

    dom.reconcileKeyedList(
        container,
        [
            { id: "t2", status: "b2" },
            { id: "t3", status: "c" },
            { id: "t1", status: "a2" },
        ],
        (item) => item.id,
        (item) => new FakeNode(item.id),
        (node, item) => {
            node.status = item.status;
        },
    );
    assert.equal(container.children[0], nodeT2);
    assert.equal(container.children[2], nodeT1);
    assert.deepEqual(
        container.children.map((c) => `${c.id}:${c.status}`),
        ["t2:b2", "t3:c", "t1:a2"],
    );

    dom.reconcileKeyedList(
        container,
        [{ id: "t3", status: "c" }],
        (item) => item.id,
        (item) => new FakeNode(item.id),
        (node, item) => {
            node.status = item.status;
        },
    );
    assert.deepEqual(
        container.children.map((c) => c.id),
        ["t3"],
    );
});

function installTaskDom(options = {}) {
    class Node {
        constructor(tag) {
            this.tag = tag;
            this.dataset = {};
            this.nodes = [];
            this.parent = null;
            this.classList = { toggle() {} };
            this.listeners = new Map();
            this.attributes = new Map();
        }
        get children() {
            return this.nodes.filter((node) => node.tag !== "#text");
        }
        get firstElementChild() {
            return this.children[0] ?? null;
        }
        get nextElementSibling() {
            const siblings = this.parent?.children ?? [];
            return siblings[siblings.indexOf(this) + 1] ?? null;
        }
        setAttribute(name, value) {
            this.attributes.set(name, value);
        }
        addEventListener(name, listener) {
            this.listeners.set(name, listener);
        }
        fire(name) {
            return this.listeners.get(name)?.();
        }
        append(...nodes) {
            for (const node of nodes) this.insertBefore(node, null);
        }
        insertBefore(node, reference) {
            node.remove();
            node.parent = this;
            const index = reference
                ? this.nodes.indexOf(reference)
                : this.nodes.length;
            this.nodes.splice(index, 0, node);
        }
        contains(node) {
            return (
                node === this ||
                this.nodes.some((child) => child.contains(node))
            );
        }
        remove() {
            if (!this.parent) return;
            if (this.contains(document.activeElement))
                document.activeElement = null;
            this.parent.nodes.splice(this.parent.nodes.indexOf(this), 1);
            this.parent = null;
        }
        focus() {
            document.activeElement = this;
        }
    }
    installGlobals({ ...options, createElement: (tag) => new Node(tag) });
    document.createTextNode = (text) =>
        Object.assign(new Node("#text"), { textContent: text });
    const find = (node, className) =>
        node.className === className
            ? node
            : node.nodes.map((child) => find(child, className)).find(Boolean);
    return { Node, find };
}

test("task status and warning deltas preserve result DOM, focused buttons, and scroll", async () => {
    const { updateTaskRow } = await import(assetUrl("scripts/views/tasks.js"));
    const { Node, find } = installTaskDom();
    const task = {
        id: "web-1",
        operation: "list",
        relay: "alice@office:22",
        active: true,
        status: "正在查询",
        warnings: [],
        result: [
            {
                role: "publish",
                session_id: "session-one",
                relay_port: 9000,
                started_at: 100,
            },
        ],
    };
    const row = new Node("article");
    updateTaskRow(row, task, false, {});
    assert.equal(
        find(row, "task-action cancel-action").textContent,
        "取消任务",
    );
    const result = find(row, "publication-table");
    const button = find(row, "session-stop-button");
    result.scrollLeft = 120;
    button.focus();
    updateTaskRow(
        row,
        {
            ...task,
            active: false,
            status: "已完成",
            warnings: [{ code: "NOTICE", message: "通知" }],
        },
        false,
        {},
    );
    assert.equal(find(row, "publication-table"), result);
    assert.equal(find(row, "session-stop-button"), button);
    assert.equal(document.activeElement, button);
    assert.equal(result.scrollLeft, 120);

    // User-driven collapse hides detail pane while keeping cached result DOM intact.
    const { state } = await import(assetUrl("scripts/state.js"));
    const { isTaskExpanded } = await import(assetUrl("scripts/views/tasks.js"));
    assert.equal(isTaskExpanded({ id: "hist-1", active: false }), false);
    assert.equal(isTaskExpanded({ id: "act-1", active: true }), true);
    state.expandedTasks.set("web-1", false);
    updateTaskRow(row, { ...task, active: false, status: "已完成" }, false, {});
    assert.equal(row._detail.hidden, true);
    assert.equal(find(row, "publication-table"), result);
    const toggle = find(row, "task-action");
    toggle.focus();
    toggle.fire("click");
    assert.equal(row._detail.hidden, false);
    assert.equal(find(row, "task-action"), toggle);
    assert.equal(document.activeElement, toggle);
    assert.equal(toggle.attributes.get("aria-expanded"), "true");
    toggle.fire("click");
    assert.equal(row._detail.hidden, true);
    assert.equal(document.activeElement, toggle);
    assert.equal(find(row, "publication-table"), result);
    state.expandedTasks.delete("web-1");
});

test("task and tunnel buttons switch from cancel to end once, keeping focus through reconnect", async () => {
    const { renderTasks } = await import(assetUrl("scripts/views/tasks.js"));
    const { stateMod } = await loadModules();
    const controls = new Map();
    const requests = [];
    const { Node, find } = installTaskDom({
        querySelector: (selector) => controls.get(selector) ?? null,
        fetch: async (url, options) => {
            requests.push([url, options.method]);
            return new Response(null, { status: 204 });
        },
    });
    const table = new Node("div");
    const tunnels = new Node("div");
    const toasts = new Node("div");
    controls.set("#task-table", table);
    controls.set("#workbench-tunnels", tunnels);
    controls.set("#toasts", toasts);
    const task = {
        id: "web-2",
        operation: "publish",
        relay: "alice@office:22",
        active: true,
        status: "连接中",
        ever_ready: false,
    };
    stateMod.applySnapshot({ tasks: [task] });
    renderTasks();
    const rowButton = find(table, "task-action cancel-action");
    const cardButton = find(tunnels, "session-stop-button");
    assert.equal(rowButton.textContent, "取消任务");
    assert.equal(cardButton.textContent, "取消任务");
    await cardButton.fire("click");
    assert.equal(toasts.children.at(-1).textContent, "已发送任务取消请求。");

    for (const [status, focus] of [
        ["运行中", rowButton],
        ["等待重连", cardButton],
    ]) {
        focus.focus();
        stateMod.applyTaskUpsert({ ...task, status, ever_ready: true });
        renderTasks();
        assert.equal(document.activeElement, focus);
        assert.equal(find(table, "task-action cancel-action"), rowButton);
        assert.equal(find(tunnels, "session-stop-button"), cardButton);
        assert.equal(rowButton.textContent, "结束任务");
        assert.equal(cardButton.textContent, "结束任务");
    }
    await rowButton.fire("click");
    assert.equal(toasts.children.at(-1).textContent, "已发送任务结束请求。");
    assert.deepEqual(requests, [
        ["/api/tasks/web-2", "DELETE"],
        ["/api/tasks/web-2", "DELETE"],
    ]);
    stateMod.applySnapshot({ tasks: [] });
});
