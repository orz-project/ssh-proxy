export const $ = (selector, root = document) => root.querySelector(selector);
export const $$ = (selector, root = document) => [
    ...root.querySelectorAll(selector),
];

export function notify(message, isError = false) {
    const container = $("#toasts");
    if (!container) return;
    const toast = document.createElement("div");
    toast.className = isError ? "toast error" : "toast";
    toast.textContent = message;
    container.append(toast);
    window.setTimeout(() => toast.remove(), 4600);
}

export function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
}

export function icon(name, className = "icon") {
    if (typeof document.createElementNS === "function") {
        const svg = document.createElementNS(
            "http://www.w3.org/2000/svg",
            "svg",
        );
        svg.setAttribute("class", className);
        svg.setAttribute("aria-hidden", "true");
        svg.setAttribute("focusable", "false");
        const use = document.createElementNS(
            "http://www.w3.org/2000/svg",
            "use",
        );
        use.setAttribute("href", `#icon-${name}`);
        svg.append(use);
        return svg;
    }
    const fallback = element("span", className);
    fallback.setAttribute?.("aria-hidden", "true");
    return fallback;
}

export async function copyText(text, successMessage = "已复制到剪贴板") {
    if (!text) return false;
    try {
        if (!globalThis.navigator?.clipboard?.writeText) {
            throw new Error("clipboard unavailable");
        }
        await globalThis.navigator.clipboard.writeText(String(text));
        notify(successMessage);
        return true;
    } catch {
        notify("无法自动复制，请手动选择内容复制。", true);
        return false;
    }
}

export function emptySmall(text, iconName = "inbox") {
    const box = element("div", "empty-state small-empty");
    const mark = element("span", "empty-mark");
    mark.setAttribute?.("aria-hidden", "true");
    mark.append(icon(iconName, "icon icon-md"));
    box.append(mark, element("p", "", text));
    return box;
}

export function appendTextItem(parent, label, value) {
    const item = element("div", "detail-item");
    item.append(
        element("span", "", label),
        element("strong", "", String(value ?? "—")),
    );
    parent.append(item);
}

export function resultTile(label, value) {
    const tile = element("div", "result-tile");
    tile.append(
        element("span", "", label),
        element("strong", "", String(value)),
    );
    return tile;
}

export function formatTime(milliseconds) {
    if (!Number.isFinite(milliseconds) || milliseconds <= 0) return "刚刚";
    return new Intl.DateTimeFormat("zh-CN", {
        hour: "2-digit",
        minute: "2-digit",
        second: "2-digit",
        hour12: false,
    }).format(new Date(milliseconds));
}

/**
 * Reconciles children of `container` against `items` by stable key,
 * preserving existing DOM nodes across updates and removals.
 */
export function reconcileKeyedList(
    container,
    items,
    getKey,
    createNode,
    updateNode,
) {
    const existing = new Map();
    for (const child of [...container.children]) {
        const key = child.dataset?.reconcileKey;
        if (key !== undefined) existing.set(key, child);
        else child.remove();
    }

    const desiredKeys = new Set();
    const nodes = [];
    for (const item of items) {
        const key = String(getKey(item));
        desiredKeys.add(key);
        let node = existing.get(key);
        if (!node) {
            node = createNode(item);
            if (!node.dataset) node.dataset = {};
            node.dataset.reconcileKey = key;
        }
        updateNode(node, item);
        nodes.push(node);
    }

    for (const [key, node] of existing) {
        if (!desiredKeys.has(key)) node.remove();
    }

    let cursor = container.firstElementChild ?? container.children?.[0] ?? null;
    for (const node of nodes) {
        if (node !== cursor) {
            container.insertBefore(node, cursor);
        } else {
            cursor = cursor.nextElementSibling ?? null;
        }
    }
}
