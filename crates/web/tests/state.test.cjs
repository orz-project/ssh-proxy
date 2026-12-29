const assert = require("node:assert/strict");
const test = require("node:test");
const { assetUrl, loadModules, resetState } = require("./helpers.cjs");

test("state reducers apply snapshots, task upserts/removals, deduplicated logs, and log limits", async () => {
    const { stateMod } = await loadModules();
    resetState(stateMod);

    stateMod.applySnapshot({
        tasks: [{ id: "w1", status: "运行中" }],
        logs: [{ id: 1, time: 100, message: "boot" }],
    });
    stateMod.applyTaskUpsert({ id: "w1", status: "已结束" });
    stateMod.applyTaskUpsert({ id: "w2", status: "连接中" });
    assert.deepEqual(
        stateMod.state.snapshot.tasks.map((t) => `${t.id}:${t.status}`),
        ["w2:连接中", "w1:已结束"],
    );
    stateMod.applyTaskRemove("w1");
    assert.deepEqual(
        stateMod.state.snapshot.tasks.map((t) => t.id),
        ["w2"],
    );

    stateMod.applyLogAppend({ id: 1, time: 100, message: "dup" });
    assert.equal(stateMod.state.snapshot.logs.length, 1);
    for (let i = 2; i <= stateMod.LOG_LIMIT + 10; i++) {
        stateMod.applyLogAppend({ id: i, time: i, message: `m${i}` });
    }
    assert.equal(stateMod.state.snapshot.logs.length, stateMod.LOG_LIMIT);
    assert.equal(stateMod.state.snapshot.logs[0].id, 11);
    stateMod.applyLogsClear();
    assert.equal(stateMod.state.snapshot.logs.length, 0);
});

test("task and log filters preserve source snapshots", async () => {
    const { filterTasks } = await import(assetUrl("scripts/views/tasks.js"));
    const { filterLogs } = await import(assetUrl("scripts/views/logs.js"));
    const tasks = [
        { id: "one", active: true },
        { id: "two", active: false },
        { id: "three", active: false, error: "拒绝连接" },
    ];
    assert.deepEqual(
        filterTasks(tasks, "active").map((task) => task.id),
        ["one"],
    );
    assert.deepEqual(
        filterTasks(tasks, "finished").map((task) => task.id),
        ["two", "three"],
    );
    assert.deepEqual(
        filterTasks(tasks, "failed").map((task) => task.id),
        ["three"],
    );
    assert.equal(filterTasks(tasks, "all"), tasks);
    const logs = [
        { level: "info", message: "[web-1] OFFICE 已连接" },
        { level: "warn", message: "[web-2] 告警：重连中" },
        { level: "error", message: "[web-3] 已停止：连接拒绝" },
    ];
    assert.deepEqual(filterLogs(logs, " office "), [logs[0]]);
    assert.deepEqual(filterLogs(logs, "已停止"), [logs[2]]);
    assert.equal(filterLogs(logs, "  "), logs);
    assert.deepEqual(filterLogs(logs, "", "warn"), [logs[1], logs[2]]);
    assert.deepEqual(filterLogs(logs, "", "error"), [logs[2]]);
    assert.deepEqual(filterLogs(logs, "拒绝", "error"), [logs[2]]);
    assert.equal(tasks.length, 3);
    assert.equal(logs.length, 3);
});
