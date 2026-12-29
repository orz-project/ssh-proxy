import { element, emptySmall, resultTile } from "../../dom.js";

export function renderResult(operation, result, task, handlers) {
    if (operation === "list" && Array.isArray(result)) {
        if (result.length === 0) {
            return emptySmall("当前没有活动会话", "list");
        }
        const table = element("div", "publication-table");
        table.setAttribute("role", "table");
        table.setAttribute("aria-label", "中继活动会话");
        const header = element("div", "publication-row header");
        header.setAttribute("role", "row");
        for (const label of [
            "类型 / 会话",
            "中继端口",
            "地址",
            "设备",
            "开始时间",
            "操作",
        ]) {
            const cell = element("span", "", label);
            cell.setAttribute("role", "columnheader");
            header.append(cell);
        }
        table.append(header);
        for (const record of result) {
            const cells = element("div", "publication-row");
            cells.setAttribute("role", "row");
            const roleLabel = record.role === "connect" ? "访问" : "发布";
            const host = record.host?.includes(":")
                ? `[${record.host}]`
                : record.host;
            const endpoint = host
                ? `${host}${record.port ? `:${record.port}` : ""}`
                : "—";
            const startedAt = new Date(record.started_at * 1000);
            const started = Number.isFinite(startedAt.getTime())
                ? startedAt.toLocaleString("zh-CN", { hour12: false })
                : "—";
            for (const [value, label] of [
                [roleLabel, "类型"],
                [record.relay_port ?? "—", "中继端口"],
                [endpoint, "地址"],
                [record.device ?? "—", "设备"],
                [started, "开始时间"],
            ]) {
                const cell = element("span", "", String(value));
                cell.dataset.label = label;
                cell.setAttribute("role", "cell");
                if (label === "类型") {
                    cell.append(
                        element("span", "session-id", record.session_id),
                    );
                }
                cells.append(cell);
            }
            const stopCell = element("span", "");
            stopCell.dataset.label = "操作";
            stopCell.setAttribute("role", "cell");
            const stopButton = element("button", "session-stop-button", "停止");
            stopButton.type = "button";
            stopButton.setAttribute(
                "aria-label",
                `停止${roleLabel}会话 ${record.session_id}`,
            );
            stopButton.addEventListener("click", () => {
                void handlers?.onKillSession?.(
                    { scope: "session", session_id: record.session_id },
                    task.connection,
                    stopButton,
                );
            });
            stopCell.append(stopButton);
            cells.append(stopCell);
            table.append(cells);
        }
        return table;
    }

    if (operation === "speed") {
        const tiles = element("div", "result-tiles");
        for (const [key, label] of [
            ["upload_mbps", "上行 Mbps"],
            ["download_mbps", "下行 Mbps"],
            ["rtt_ms", "往返延迟 ms"],
            ["jitter_ms", "抖动 ms"],
        ]) {
            const value = result[key];
            tiles.append(
                resultTile(
                    label,
                    Number.isFinite(value) ? Number(value).toFixed(2) : "—",
                ),
            );
        }
        return tiles;
    }

    if (operation === "check") {
        const tiles = element("div", "result-tiles");
        tiles.append(
            resultTile("安装状态", result.installed ? "已安装" : "未安装"),
        );
        tiles.append(
            resultTile(
                "安装方式",
                result.installed
                    ? result.managed
                        ? "客户端托管"
                        : "手动部署"
                    : "—",
            ),
        );
        tiles.append(resultTile("代理版本", result.version ?? "—"));
        tiles.append(
            resultTile(
                "版本状态",
                result.up_to_date === true
                    ? "已是最新"
                    : result.up_to_date === false
                      ? "可更新"
                      : "—",
            ),
        );
        tiles.append(
            resultTile(
                "SHA-256",
                result.sha256 ? `${result.sha256.slice(0, 12)}…` : "—",
            ),
        );
        tiles.append(resultTile("代理路径", result.path ?? "—"));
        return tiles;
    }

    if (operation === "install") {
        const tiles = element("div", "result-tiles");
        tiles.append(
            resultTile(
                "操作结果",
                result.updated
                    ? "已更新"
                    : result.installed
                      ? "已安装"
                      : "未变更",
            ),
        );
        tiles.append(resultTile("代理版本", result.version ?? "—"));
        tiles.append(
            resultTile(
                "SHA-256",
                result.sha256 ? `${result.sha256.slice(0, 12)}…` : "—",
            ),
        );
        tiles.append(resultTile("代理路径", result.path ?? "—"));
        return tiles;
    }

    if (operation === "kill") {
        const tiles = element("div", "result-tiles");
        tiles.append(resultTile("已停止会话", `${result.stopped ?? 0}`));
        tiles.append(resultTile("中继代数", result.generation ?? "—"));
        return tiles;
    }

    if (operation === "publish" || operation === "connect") return null;
    return element("pre", "log-message", JSON.stringify(result, null, 2));
}
