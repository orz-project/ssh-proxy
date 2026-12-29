const assert = require("node:assert/strict");
const { webcrypto } = require("node:crypto");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const assetsDir = path.join(__dirname, "../assets");
const assetUrl = (rel) => pathToFileURL(path.join(assetsDir, rel)).href;

async function loadModules() {
    const [api, stateMod, dom, dialogs, connections] = await Promise.all([
        import(assetUrl("scripts/api.js")),
        import(assetUrl("scripts/state.js")),
        import(assetUrl("scripts/dom.js")),
        import(assetUrl("scripts/dialogs.js")),
        import(assetUrl("scripts/views/connections.js")),
    ]);
    return { api, stateMod, dom, dialogs, connections };
}

function installGlobals({
    hash = "",
    storage = new Map(),
    local = new Map(),
    authentication = "required",
    fetch = () => {
        throw new Error("unexpected fetch");
    },
    querySelector,
    querySelectorAll,
    createElement,
} = {}) {
    const location = { hash, pathname: "/", search: "" };
    globalThis.crypto = globalThis.crypto ?? webcrypto;
    globalThis.fetch = fetch;
    globalThis.sessionStorage = {
        getItem: (key) => storage.get(key) ?? null,
        setItem: (key, value) => storage.set(key, value),
    };
    globalThis.localStorage = {
        getItem: (key) => local.get(key) ?? null,
        setItem: (key, value) => local.set(key, value),
        removeItem: (key) => local.delete(key),
    };
    globalThis.window = {
        location,
        localStorage: globalThis.localStorage,
        history: {
            replaceState: (_, __, url) => {
                assert.equal(url, "/");
                location.hash = "";
            },
        },
        setTimeout: () => 0,
        clearTimeout() {},
    };
    globalThis.document = {
        createElement: createElement ?? (() => ({})),
        querySelector:
            querySelector ??
            ((selector) => {
                if (selector === 'meta[name="ssh-proxy-authentication"]') {
                    return { content: authentication };
                }
                return null;
            }),
        querySelectorAll: querySelectorAll ?? (() => []),
    };
    return { location, storage };
}

function resetState(stateMod) {
    stateMod.state.activePage = "connections";
    stateMod.state.workbenchTab = "connect";
    stateMod.state.snapshot = { tasks: [], logs: [] };
    stateMod.state.sshHosts = [];
    stateMod.state.sshHostsWarning = null;
    stateMod.state.presets = [];
    stateMod.state.expandedTasks.clear();
    stateMod.state.authentication = null;
    stateMod.state.shownInstallPrompts.clear();
    stateMod.state.sessionToken = null;
    stateMod.state.session = null;
    stateMod.state.taskFilter = "all";
    stateMod.state.logQuery = "";
    stateMod.state.logLevel = "all";
    stateMod.state.logOutputLevel = "info";
    stateMod.state.logAutoScroll = true;
    stateMod.state.pendingLogCount = 0;
}

module.exports = { assetUrl, loadModules, installGlobals, resetState };
