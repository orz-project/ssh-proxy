export const THEME_STORAGE_KEY = "ssh-proxy-theme";
const VALID_THEMES = new Set(["system", "light", "dark"]);

let currentPreference = "system";
let mediaUnsubscribe = null;

function readStoredTheme() {
    try {
        const raw = window.localStorage?.getItem(THEME_STORAGE_KEY);
        if (VALID_THEMES.has(raw)) return raw;
    } catch {
        // Storage may be disabled in private browsing contexts.
    }
    return "system";
}

function writeStoredTheme(mode) {
    try {
        window.localStorage?.setItem(THEME_STORAGE_KEY, mode);
    } catch {
        // Ignore storage errors and keep the in-memory preference.
    }
}

export function getThemePreference() {
    return currentPreference;
}

export function resolveTheme(mode = currentPreference) {
    if (mode === "light" || mode === "dark") return mode;
    const prefersDark =
        window.matchMedia?.("(prefers-color-scheme: dark)")?.matches ?? false;
    return prefersDark ? "dark" : "light";
}

function syncThemeControls(mode) {
    const resolved = resolveTheme(mode);
    const root = document.documentElement;
    if (root) {
        if (mode === "system") {
            delete root.dataset?.theme;
            root.removeAttribute?.("data-theme");
        } else if (root.dataset) {
            root.dataset.theme = mode;
        } else {
            root.setAttribute?.("data-theme", mode);
        }
    }
    const meta = document.querySelector?.('meta[name="theme-color"]');
    if (meta) {
        meta.content = resolved === "dark" ? "#0f1216" : "#f6f7f9";
    }
    for (const button of document.querySelectorAll?.("[data-theme-choice]") ??
        []) {
        const active = button.dataset?.themeChoice === mode;
        button.classList?.toggle("active", active);
        button.setAttribute?.("aria-pressed", String(active));
    }
}

export function applyTheme(mode) {
    const next = VALID_THEMES.has(mode) ? mode : "system";
    currentPreference = next;
    writeStoredTheme(next);
    syncThemeControls(next);
    return next;
}

export function initTheme() {
    currentPreference = readStoredTheme();
    syncThemeControls(currentPreference);

    for (const button of document.querySelectorAll?.("[data-theme-choice]") ??
        []) {
        button.addEventListener("click", () => {
            applyTheme(button.dataset?.themeChoice ?? "system");
        });
    }

    mediaUnsubscribe?.();
    const media = window.matchMedia?.("(prefers-color-scheme: dark)");
    if (media?.addEventListener) {
        const onChange = () => {
            if (currentPreference === "system") {
                syncThemeControls("system");
            }
        };
        media.addEventListener("change", onChange);
        mediaUnsubscribe = () => media.removeEventListener("change", onChange);
    }
    return currentPreference;
}
