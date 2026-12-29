const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const { assetUrl, installGlobals } = require("./helpers.cjs");

function fixture() {
    const fields = new Map();
    const field = (selector) => {
        if (!fields.has(selector)) {
            fields.set(selector, {
                value: "",
                get valueAsNumber() {
                    return this.value === "" ? NaN : Number(this.value);
                },
                checked: false,
                hidden: false,
                disabled: selector === "#save-settings",
                inert: false,
                handlers: new Map(),
                addEventListener(name, handler) {
                    this.handlers.set(name, handler);
                },
            });
        }
        return fields.get(selector);
    };
    installGlobals({ querySelector: field });
    return field;
}

test("settings remain unavailable until the initial configuration is applied", async () => {
    const { initSettingsView, showSettings, readSettings } = await import(
        assetUrl("scripts/views/settings.js")
    );
    const field = fixture();
    initSettingsView();
    assert.equal(field("#settings-form").inert, true);
    assert.equal(field("#save-settings").disabled, true);

    let resolve;
    const configuration = new Promise((accept) => {
        resolve = accept;
    });
    const loading = configuration.then(showSettings);
    await Promise.resolve();
    assert.equal(
        field("#settings-form").inert,
        true,
        "a delayed response must not allow edits that will be overwritten",
    );
    resolve({
        log_level: "warn",
        identity: "/keys/work",
        known_hosts: "/keys/hosts",
        retry: 3,
        retry_delay: 2,
        web_port: 8788,
        host: "127.0.0.1",
        unsafe: false,
        disable_auth: false,
    });
    await loading;
    assert.equal(field("#settings-form").inert, false);
    assert.equal(field("#save-settings").disabled, false);
    assert.equal(readSettings().identity, "/keys/work");
    assert.equal(readSettings().web_port, 8788);
    assert.equal(field("#settings-dirty-badge").hidden, true);
});

test("settings are inert before JavaScript starts or when initial loading fails", async () => {
    const html = fs.readFileSync(
        path.join(__dirname, "../assets/index.html"),
        "utf8",
    );
    assert.match(html, /<form\b[^>]*id="settings-form"[^>]*\binert\b/);
    const { initSettingsView } = await import(
        assetUrl("scripts/views/settings.js")
    );
    const field = fixture();
    initSettingsView();
    await Promise.reject(new Error("configuration unavailable")).catch(
        () => {},
    );
    assert.equal(field("#settings-form").inert, true);
    assert.equal(field("#save-settings").disabled, true);
});
