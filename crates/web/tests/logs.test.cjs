const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const test = require("node:test");
const {
    assetUrl,
    installGlobals,
    loadModules,
    resetState,
} = require("./helpers.cjs");

class Node {
    constructor(tag) {
        this.tag = tag;
        this.dataset = {};
        this.children = [];
        this.parent = null;
        this.scrollTop = 0;
        this.clientHeight = 40;
        this.handlers = {};
        this.classList = { toggle() {} };
    }
    get firstElementChild() {
        return this.children[0] ?? null;
    }
    get nextElementSibling() {
        const siblings = this.parent?.children ?? [];
        return siblings[siblings.indexOf(this) + 1] ?? null;
    }
    get scrollHeight() {
        return this.children.length * 20;
    }
    getBoundingClientRect() {
        const top = this.parent
            ? this.parent.children.indexOf(this) * 20 - this.parent.scrollTop
            : 0;
        return { top, bottom: top + 20 };
    }
    setAttribute() {}
    addEventListener(name, handler) {
        this.handlers[name] = handler;
    }
    append(...nodes) {
        for (const node of nodes) this.insertBefore(node, null);
    }
    replaceChildren(...nodes) {
        for (const node of [...this.children]) node.remove();
        this.append(...nodes);
    }
    insertBefore(node, reference) {
        node.remove();
        node.parent = this;
        const index = reference
            ? this.children.indexOf(reference)
            : this.children.length;
        this.children.splice(index, 0, node);
    }
    remove() {
        if (!this.parent) return;
        this.parent.children.splice(this.parent.children.indexOf(this), 1);
        this.parent = null;
    }
}

async function fixture() {
    const { stateMod } = await loadModules();
    const logs = await import(assetUrl("scripts/views/logs.js"));
    resetState(stateMod);
    const list = new Node("list");
    const controls = new Map([
        ["#copy-logs", new Node("button")],
        ["#export-logs", new Node("button")],
        ["#log-error-badge", new Node("span")],
        ["#log-count", new Node("span")],
    ]);
    installGlobals({
        createElement: (tag) => new Node(tag),
        querySelector: (selector) =>
            selector === "#log-list" ? list : (controls.get(selector) ?? null),
    });
    logs.setLogAutoScroll(true);
    logs.renderLogs();
    return { ...logs, ...stateMod, list, controls };
}

const entry = (id, level = "info") => ({
    id,
    time: id,
    message: `log ${id}`,
    level,
});

test("log rows and text share short labels and preserve legacy success and source levels", async () => {
    const { state, renderLogs, formatLogsAsText, list } = await fixture();
    const levels = [
        "success",
        "info",
        "debug",
        "warn",
        "warning",
        "error",
        "unknown",
        undefined,
    ];
    const labels = ["[I]", "[I]", "[D]", "[W]", "[W]", "[E]", "[I]", "[I]"];
    const logs = Object.freeze(
        levels.map((level, index) =>
            Object.freeze({ ...entry(index + 1), time: 0, level }),
        ),
    );
    state.snapshot.logs = logs;
    renderLogs();
    assert.deepEqual(
        list.children.map((row) => row.children[1].textContent),
        labels,
    );
    assert.equal(list.children[0].className, "log-row level-info");
    assert.equal(list.children[1].className, "log-row level-info");
    assert.equal(list.children[2].className, "log-row level-debug");
    assert.equal(list.children[4].className, "log-row level-warn");
    assert.equal(
        formatLogsAsText(logs),
        labels
            .map((label, index) => `[刚刚]     ${label} log ${index + 1}`)
            .join("\n"),
    );
    assert.equal(state.snapshot.logs, logs);
    assert.deepEqual(
        logs.map((log) => log.level),
        levels,
    );
});

test("text logs align timestamps, tags and messages without ANSI escapes", async () => {
    const { formatLogsAsText } = await fixture();
    const logs = ["success", "info", "debug", "warn", "error"].map(
        (level, index) => ({
            ...entry(index + 1, level),
            time: index === 0 ? 0 : index + 1,
            message: `message ${index}`,
        }),
    );
    const text = formatLogsAsText(logs);
    const lines = text.split("\n");
    assert.match(lines[0], /^\[刚刚\] {5}\[I\] message 0$/);
    for (const [index, label] of [
        [1, "I"],
        [2, "D"],
        [3, "W"],
        [4, "E"],
    ]) {
        assert.match(
            lines[index],
            new RegExp(
                `^\\[\\d{2}:\\d{2}:\\d{2}\\] \\[${label}\\] message ${index}$`,
            ),
        );
    }
    for (const line of lines) {
        const prefix = line.slice(0, line.indexOf("message"));
        const columns = [...prefix].reduce(
            (width, character) =>
                width + (/[\u4e00-\u9fff]/u.test(character) ? 2 : 1),
            0,
        );
        assert.equal(columns, 15, line);
    }
    assert.doesNotMatch(text, /\u001b/u);
});

test("log tag colors and left alignment preserve responsive message columns", () => {
    const styles = readFileSync(new URL(assetUrl("styles/pages.css")), "utf8");
    const responsive = readFileSync(
        new URL(assetUrl("styles/responsive.css")),
        "utf8",
    );
    assert.match(styles, /\.log-level-tag\s*\{[^}]*place-items: center start;/);
    assert.match(styles, /--log-info: #0e7490;/);
    assert.match(styles, /--log-info: #67e8f9;/);
    for (const [level, color] of [
        ["info", "log-info"],
        ["debug", "text-muted"],
        ["warn", "warning"],
        ["error", "danger"],
    ]) {
        assert.match(
            styles,
            new RegExp(
                `\\.log-row\\.level-${level} \\.log-level-tag\\s*\\{[^}]*color: var\\(--${color}\\);`,
            ),
        );
    }
    assert.doesNotMatch(styles, /\.log-row\.level-success/);
    assert.match(
        styles,
        /\.log-row\s*\{[^}]*grid-template-columns: 74px 36px minmax\(0, 1fr\);/,
    );
    assert.match(
        responsive,
        /\.log-row\s*\{[^}]*grid-template-columns: 64px 36px minmax\(0, 1fr\);/,
    );
});

test("warning aliases and legacy success retain filter and error badge behavior", async () => {
    const { filterLogs, state, renderLogs, controls } = await fixture();
    const logs = Object.freeze([
        Object.freeze(entry(1, "success")),
        Object.freeze(entry(2, "debug")),
        Object.freeze(entry(3, "warn")),
        Object.freeze(entry(4, "warning")),
        Object.freeze(entry(5, "error")),
    ]);
    assert.deepEqual(filterLogs(logs, "", "warn"), logs.slice(2));
    assert.deepEqual(filterLogs(logs, "", "error"), [logs[4]]);
    assert.deepEqual(filterLogs(logs, "log 4", "warn"), [logs[3]]);
    assert.equal(filterLogs(logs), logs);
    assert.equal(logs[3].level, "warning");
    state.snapshot.logs = logs;
    renderLogs();
    assert.equal(controls.get("#log-error-badge").textContent, "1");
    assert.equal(controls.get("#log-error-badge").hidden, false);
    state.snapshot.logs = logs.slice(0, 2);
    renderLogs();
    assert.equal(controls.get("#log-error-badge").textContent, "0");
    assert.equal(controls.get("#log-error-badge").hidden, true);
    assert.deepEqual(filterLogs(state.snapshot.logs, "", "warn"), []);
    assert.equal(logs[0].level, "success");
    assert.equal(logs[1].level, "debug");
});

test("replacing log history on a level change updates counts without marking old rows as new", async () => {
    const {
        state,
        applySnapshot,
        applyLogAppend,
        setLogAutoScroll,
        renderLogs,
        list,
        controls,
    } = await fixture();
    const history = [entry(1, "debug"), entry(2, "error")];
    applySnapshot({ log_level: "error", logs: history.slice(1) });
    renderLogs();
    setLogAutoScroll(false);
    assert.equal(controls.get("#log-count").textContent, "1 条记录");

    applySnapshot({ log_level: "debug", logs: history });
    renderLogs();
    assert.equal(list.children.length, 2);
    assert.equal(state.pendingLogCount, 0);
    applyLogAppend(entry(3, "warn"));
    renderLogs();
    assert.equal(state.pendingLogCount, 1);
    assert.equal(controls.get("#log-error-badge").textContent, "1");

    applySnapshot({ log_level: "off", logs: [] });
    renderLogs();
    assert.equal(controls.get("#log-count").textContent, "0 条记录");
    assert.equal(controls.get("#log-error-badge").hidden, true);
    assert.equal(list.children[0].children[1].textContent, "日志记录已关闭");
    assert.equal(state.pendingLogCount, 0);
});

test("copy and export use the same display labels including debug", async (t) => {
    const { state, initLogsView, controls } = await fixture();
    state.snapshot.logs = ["success", "info", "debug", "warning", "error"].map(
        (level, index) => ({ ...entry(index + 1, level), time: 0 }),
    );
    const expected =
        "[刚刚]     [I] log 1\n[刚刚]     [I] log 2\n[刚刚]     [D] log 3\n[刚刚]     [W] log 4\n[刚刚]     [E] log 5";
    let copied;
    const navigatorDescriptor = Object.getOwnPropertyDescriptor(
        globalThis,
        "navigator",
    );
    Object.defineProperty(globalThis, "navigator", {
        configurable: true,
        value: {
            clipboard: {
                writeText: async (text) => {
                    copied = text;
                },
            },
        },
    });
    t.after(() => {
        if (navigatorDescriptor) {
            Object.defineProperty(globalThis, "navigator", navigatorDescriptor);
        } else {
            delete globalThis.navigator;
        }
    });
    let exported;
    t.mock.method(URL, "createObjectURL", (blob) => {
        exported = blob;
        return "blob:test";
    });
    let link;
    let clicked = false;
    const createElement = document.createElement;
    t.mock.method(document, "createElement", (tag) => {
        const node = createElement(tag);
        if (tag === "a") {
            link = node;
            node.click = () => {
                clicked = true;
            };
        }
        return node;
    });
    initLogsView();
    controls.get("#copy-logs").handlers.click();
    await Promise.resolve();
    assert.equal(copied, expected);
    assert.doesNotMatch(copied, /\u001b/u);
    controls.get("#export-logs").handlers.click();
    const exportedText = await exported.text();
    assert.equal(exportedText, `${expected}\n`);
    assert.doesNotMatch(exportedText, /\u001b/u);
    assert.equal(clicked, true);
    assert.equal(link.href, "blob:test");
    assert.match(link.download, /^ssh-proxy-logs-.*\.txt$/);
    assert.deepEqual(
        state.snapshot.logs.map((log) => log.level),
        ["success", "info", "debug", "warning", "error"],
    );
});

test("paused logs count new entries and keep the reading anchor at the log limit", async () => {
    const {
        state,
        LOG_LIMIT,
        applyLogAppend,
        renderLogs,
        setLogAutoScroll,
        list,
    } = await fixture();
    state.snapshot.logs = Array.from({ length: LOG_LIMIT }, (_, index) =>
        entry(index + 1),
    );
    renderLogs();
    setLogAutoScroll(false);
    list.scrollTop = 100;
    const anchor = list.children[5];
    const top = anchor.getBoundingClientRect().top;

    applyLogAppend(entry(LOG_LIMIT + 1));
    renderLogs();
    assert.equal(state.pendingLogCount, 1);
    assert.equal(anchor.getBoundingClientRect().top, top);
    renderLogs();
    assert.equal(
        state.pendingLogCount,
        1,
        "repeated snapshots must not count existing logs",
    );
});

test("changing log filters does not report existing matches as new logs", async () => {
    const { state, renderLogs, setLogAutoScroll } = await fixture();
    state.snapshot.logs = [entry(1), entry(2, "error")];
    renderLogs();
    setLogAutoScroll(false);
    state.logLevel = "error";
    renderLogs();
    assert.equal(state.pendingLogCount, 0);
    state.logLevel = "all";
    renderLogs();
    assert.equal(state.pendingLogCount, 0);
    state.logQuery = "log";
    renderLogs();
    assert.equal(state.pendingLogCount, 0);
});

test("manual pause persists at the bottom, but reading-scroll pause can automatically resume", async () => {
    const { state, renderLogs, initLogsView, setLogAutoScroll, list } =
        await fixture();
    state.snapshot.logs = Array.from({ length: 10 }, (_, index) =>
        entry(index + 1),
    );
    renderLogs();
    initLogsView();
    setLogAutoScroll(false);
    list.scrollTop = list.scrollHeight - list.clientHeight;
    list.handlers.scroll();
    assert.equal(state.logAutoScroll, false);

    setLogAutoScroll(true);
    list.scrollTop = 0;
    list.handlers.scroll();
    assert.equal(state.logAutoScroll, false);
    list.scrollTop = list.scrollHeight - list.clientHeight;
    list.handlers.scroll();
    assert.equal(state.logAutoScroll, true);
});
