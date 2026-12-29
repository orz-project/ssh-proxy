import { $, element } from "../../dom.js";
import { state } from "../../state.js";

function formatHostMeta(entry) {
    const parts = [];
    const target = entry.hostname || entry.alias;
    const userPrefix = entry.user ? `${entry.user}@` : "";
    const portSuffix = entry.port ? `:${entry.port}` : "";
    parts.push(`${userPrefix}${target}${portSuffix}`);
    if (entry.proxy_jump) parts.push(`跳板 ${entry.proxy_jump}`);
    return parts.join(" · ");
}

export function updateSshHostPreview() {
    const preview = $("#ssh-host-preview");
    const input = $("#relay-host");
    if (!preview || !input) return;
    const value = input.value.trim().toLocaleLowerCase();
    const match = (state.sshHosts ?? []).find(
        (item) => item.alias.toLocaleLowerCase() === value,
    );
    if (!match) {
        preview.hidden = true;
        preview.textContent = "";
        return;
    }
    preview.hidden = false;
    preview.textContent = `解析目标：${formatHostMeta(match)}`;
}

export function initSshHostCombobox() {
    const input = $("#relay-host");
    const menu = $("#ssh-host-menu");
    if (!input || !menu) return;

    let activeIndex = -1;
    let visibleHosts = [];

    const closeMenu = () => {
        menu.hidden = true;
        activeIndex = -1;
        input.setAttribute("aria-expanded", "false");
        input.removeAttribute?.("aria-activedescendant");
    };

    const selectHost = (entry) => {
        input.value = entry.alias;
        closeMenu();
        updateSshHostPreview();
        input.focus();
    };

    const renderMenu = () => {
        const hosts = state.sshHosts ?? [];
        const query = input.value.trim().toLocaleLowerCase();
        visibleHosts = query
            ? hosts.filter(
                  (entry) =>
                      entry.alias.toLocaleLowerCase().includes(query) ||
                      (entry.hostname ?? "")
                          .toLocaleLowerCase()
                          .includes(query) ||
                      (entry.user ?? "").toLocaleLowerCase().includes(query),
              )
            : hosts;
        if (visibleHosts.length === 0) {
            closeMenu();
            return;
        }
        menu.replaceChildren();
        activeIndex = -1;
        input.removeAttribute?.("aria-activedescendant");
        visibleHosts.slice(0, 12).forEach((entry, index) => {
            const option = element("button", "combobox-option");
            option.type = "button";
            option.id = `ssh-host-option-${index}`;
            option.setAttribute("role", "option");
            option.setAttribute("aria-selected", "false");
            option.dataset.index = String(index);
            option.append(
                element("strong", "", entry.alias),
                element("span", "", formatHostMeta(entry)),
            );
            option.addEventListener("mousedown", (event) => {
                event.preventDefault();
                selectHost(entry);
            });
            menu.append(option);
        });
        menu.hidden = false;
        input.setAttribute("aria-expanded", "true");
    };

    const syncHighlight = () => {
        const options = [...menu.children];
        options.forEach((node, index) => {
            const active = index === activeIndex;
            node.classList.toggle("active", active);
            node.setAttribute("aria-selected", String(active));
            if (active) node.scrollIntoView?.({ block: "nearest" });
        });
        if (activeIndex >= 0 && options[activeIndex]?.id) {
            input.setAttribute(
                "aria-activedescendant",
                options[activeIndex].id,
            );
        } else {
            input.removeAttribute?.("aria-activedescendant");
        }
    };

    input.addEventListener("focus", renderMenu);
    input.addEventListener("input", () => {
        updateSshHostPreview();
        renderMenu();
    });
    input.addEventListener("blur", () => {
        window.setTimeout(closeMenu, 140);
    });
    input.addEventListener("keydown", (event) => {
        if (menu.hidden) {
            if (
                event.key === "ArrowDown" &&
                (state.sshHosts?.length ?? 0) > 0
            ) {
                renderMenu();
                event.preventDefault();
            }
            return;
        }
        const count = Math.min(visibleHosts.length, 12);
        if (event.key === "ArrowDown") {
            event.preventDefault();
            activeIndex = (activeIndex + 1) % count;
            syncHighlight();
        } else if (event.key === "ArrowUp") {
            event.preventDefault();
            activeIndex = (activeIndex - 1 + count) % count;
            syncHighlight();
        } else if (event.key === "Enter" && activeIndex >= 0) {
            event.preventDefault();
            selectHost(visibleHosts[activeIndex]);
        } else if (event.key === "Escape") {
            closeMenu();
        }
    });
}
