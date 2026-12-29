const assert = require("node:assert/strict");
const test = require("node:test");
const { assetUrl, installGlobals } = require("./helpers.cjs");

test("presets save, deduplicate by name, cap at MAX_PRESETS, delete, and format summaries", async () => {
    const presetsMod = await import(assetUrl("scripts/presets.js"));
    const local = new Map();
    installGlobals({ local });
    presetsMod.clearPresetsCache();

    assert.deepEqual(presetsMod.loadPresets(), []);

    let list = presetsMod.savePreset({
        name: "生产数据库",
        operation: "connect",
        relay: "office",
        local_host: "127.0.0.1",
        local_port: 15432,
        relay_port: 5432,
    });
    assert.equal(list.length, 1);
    assert.equal(
        presetsMod.presetSummary(list[0]),
        "office · 127.0.0.1:15432 ← :5432",
    );

    list = presetsMod.savePreset({
        name: "本地预览服务",
        operation: "publish",
        relay: "edge",
        target_host: "127.0.0.1",
        target_port: 3000,
        relay_port: 9000,
    });
    assert.equal(list.length, 2);
    assert.equal(list[0].name, "本地预览服务");
    assert.equal(
        presetsMod.presetSummary(list[0]),
        "edge · 127.0.0.1:3000 → :9000",
    );

    // Case-insensitive same-name overwrite updates rather than duplicating.
    list = presetsMod.savePreset({
        name: "生产数据库",
        operation: "connect",
        relay: "office",
        local_host: "127.0.0.1",
        local_port: 25432,
        relay_port: 5432,
    });
    assert.equal(list.length, 2);
    assert.equal(list[0].local_port, 25432);

    const deletedId = list[0].id;
    list = presetsMod.deletePreset(deletedId);
    assert.equal(list.length, 1);
    assert.equal(list[0].name, "本地预览服务");
});

test("presets fall back to in-memory cache when localStorage throws", async () => {
    const presetsMod = await import(assetUrl("scripts/presets.js"));
    installGlobals();
    presetsMod.clearPresetsCache();
    window.localStorage.setItem = () => {
        throw new Error("quota exceeded");
    };
    window.localStorage.getItem = () => {
        throw new Error("storage blocked");
    };

    const list = presetsMod.savePreset({
        name: "临时隧道",
        operation: "connect",
        relay: "relay.example",
        local_host: "127.0.0.1",
        local_port: 8080,
        relay_port: 9000,
    });
    assert.equal(list.length, 1);
    assert.equal(presetsMod.loadPresets()[0].name, "临时隧道");
    assert.throws(
        () => presetsMod.savePreset({ name: "缺失主机", relay: "" }),
        /预设名称/,
    );
});

test("a quota error does not restore stale persisted presets after saving or deleting", async () => {
    const presetsMod = await import(assetUrl("scripts/presets.js"));
    const local = new Map();
    installGlobals({ local });
    presetsMod.clearPresetsCache();
    const original = presetsMod.savePreset({ name: "原有", relay: "relay-a" });
    const persisted = local.get(presetsMod.PRESETS_STORAGE_KEY);
    window.localStorage.setItem = () => {
        throw new Error("quota exceeded");
    };

    const saved = presetsMod.savePreset({ name: "新增", relay: "relay-b" });
    assert.equal(saved.length, 2);
    assert.deepEqual(presetsMod.loadPresets(), saved);
    const deleted = presetsMod.deletePreset(original[0].id);
    assert.deepEqual(
        deleted.map((preset) => preset.name),
        ["新增"],
    );
    assert.deepEqual(presetsMod.loadPresets(), deleted);
    assert.equal(local.get(presetsMod.PRESETS_STORAGE_KEY), persisted);
    presetsMod.clearPresetsCache();
});

test("presets store only whitelisted connection parameters and enforce the limit", async () => {
    const presetsMod = await import(assetUrl("scripts/presets.js"));
    const local = new Map();
    installGlobals({ local });
    presetsMod.clearPresetsCache();
    for (let index = 0; index <= presetsMod.MAX_PRESETS; index++) {
        presetsMod.savePreset({
            name: `预设 ${index}`,
            relay: "relay",
            password: "secret-password",
            token: "secret-token",
        });
    }
    assert.equal(presetsMod.loadPresets().length, presetsMod.MAX_PRESETS);
    assert.doesNotMatch(local.get(presetsMod.PRESETS_STORAGE_KEY), /secret-/);
    presetsMod.clearPresetsCache();
});
