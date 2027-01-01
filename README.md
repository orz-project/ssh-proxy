# SSH Proxy

SSH Proxy 通过已有的 SSH 服务器发布和访问 TCP 服务，并测量吞吐量、往返延迟和抖动，支持 Windows x64、Linux x64 和 Android ARM64。

## 使用

客户端为 `ssh-proxy`（Windows 为 `ssh-proxy.exe`），无需安装外部 SSH/SFTP 程序。详细参数见 `ssh-proxy --help` 或 `ssh-proxy <子命令> --help`。

### Web 界面

```sh
ssh-proxy web
```

用浏览器打开终端打印的完整链接。默认监听 `127.0.0.1:8787`，链接包含认证 token；用 `ssh-proxy web --port 0` 自动分配空闲端口。

默认仅监听本机，并启用 token 认证。通过 `--host` 更改监听地址或用 `--disable-auth` 关闭认证，须启用 `--unsafe` 或配置中的 `"unsafe": true`；关闭认证后，任何能访问该端口的人都可以管理任务和设置。

### 转发原理

受控端和控制端都主动连接同一中继的 SSH，使用相同 SSH 账号和 `--proxy-port`；受控服务无需直接暴露到公网。

```mermaid
sequenceDiagram
    autonumber
    participant C as 控制端 connect<br/>(本地 :18080)
    participant R as 中继服务器<br/>(SSH :22 / 代理 :9000)
    participant P as 受控端 publish<br/>(目标 :8080)

    rect rgba(59, 130, 246, 0.1)
        Note over C,P: 阶段一：建立 SSH 隧道（两端均主动外连，受控端无需暴露公网）
        P->>R: 主动连接 SSH :22，建立反向转发（绑定至 127.0.0.1:9000）
        C->>R: 主动连接 SSH :22，打通本地 18080 到中继 9000 的转发
    end

    rect rgba(34, 197, 94, 0.1)
        Note over C,P: 阶段二：业务数据转发（请求与响应均走加密隧道）
        C->>R: 本地应用访问 :18080 → 经隧道转发至代理 :9000
        R->>P: 经反向转发投递至目标服务 :8080
        P-->>R: 返回目标服务响应
        R-->>C: 经隧道回传至本地应用
    end
```

| 端         | 作用                             | 示例地址                        |
| ---------- | -------------------------------- | ------------------------------- |
| 受控端     | `publish` 发布目标服务           | `127.0.0.1:8080`                |
| 中继服务器 | SSH 接入，agent 监听固定代理端口 | SSH `22`；代理 `127.0.0.1:9000` |
| 控制端     | `connect` 监听本地端口供应用访问 | `127.0.0.1:18080`               |

示例中，两端通过 SSH 端口 22 连接中继。控制端访问本地端口 18080，流量经中继的代理端口 9000 到达受控端的目标服务端口 8080。

### 发布与访问服务

两端连接同一中继 SSH 服务器，使用相同的 SSH 账号，并用 `--proxy-port` 指定相同的中继代理端口。将下例中的 `alice@relay.example` 换成实际账号和主机名：

```sh
# 发布端：发布本机 8080 服务
ssh-proxy publish --relay alice@relay.example --local 8080 --proxy-port 9000

# 访问端：通过本机 18080 访问该服务
ssh-proxy connect --relay alice@relay.example --local 18080 --proxy-port 9000
```

先运行发布端命令。发行版客户端内置三个平台的中继代理，首次安装到中继登录用户的 `~/.ssh-proxy/bin` 时需要确认；无人值守时可在 `publish` 后添加 `--install-agent` 预先授权。访问端使用已安装的代理。

两端显示「已就绪」或 `ready` 后，保持命令运行，在访问端打开 `http://127.0.0.1:18080/`。首次就绪前按 Ctrl+C 会取消任务（退出码 130）；首次就绪后按 Ctrl+C 会正常结束任务（退出码 0），即使任务正在重连。SIGTERM 的退出码仍为 143。Web 界面和日志也区分「已取消」与「已结束」。

- `--relay` 指定中继 SSH 连接，格式为 `[用户@]主机[:端口]`，例如 `alice@relay.example:2222`，也可直接使用 SSH 主机别名。SSH 端口默认为 22。
- `--local` 在 `publish` 中指定目标服务地址，在 `connect` 中指定本地监听地址。只写端口时，主机默认为 `127.0.0.1`；也可写成 `主机:端口`，例如 `localhost:8080` 或 `[::1]:8080`。

命令行和 Web 界面都从 `~/.ssh/config` 读取主机别名和连接选项。Linux 上还会读取 `/etc/ssh/ssh_config`，并按其中的 `Include` 指令加载配置片段（通常为 `/etc/ssh/ssh_config.d/*.conf`）。如果系统主文件不存在，则直接按文件名顺序加载该目录下的 `*.conf`。用户名、端口等选项以显式指定的值为准，其次是用户配置，最后是系统配置。

### 其他常用命令

```sh
ssh-proxy interactive                                 # 交互模式，支持 Tab 补全
ssh-proxy list --relay alice@relay.example            # 查看任务
ssh-proxy speed --relay alice@relay.example           # 测量速率、延迟和抖动
ssh-proxy agent check --relay alice@relay.example     # 检查中继代理
ssh-proxy config show                                # 查看配置路径和生效值

# 停止指定任务，将 SESSION_ID 换成 list 返回的会话 ID
ssh-proxy kill --relay alice@relay.example --session SESSION_ID
```

`kill` 也可用 `--proxy-port <PORT>` 或 `--all` 指定停止范围。配置可在 Web 界面的「设置」页保存，或通过 `--config <文件>` 指定；命令行参数优先。CLI 默认按环境选择中英文，可通过 `SSH_PROXY_LANG=zh` 或 `SSH_PROXY_LANG=en` 覆盖；需要结构化输出时添加全局 `--json`。

## 编译

准备以下环境：

- Rust 和 `sccache`（未安装 sccache 时，在构建命令前加 `RUSTC_WRAPPER=` 跳过）。
- Linux x64 需要 Rust 的 `x86_64-unknown-linux-musl` 目标和 musl 工具链。Debian/Ubuntu 上运行 `sudo apt install musl-tools`。
- Windows 交叉编译需要 `cargo-xwin` 和 `x86_64-pc-windows-msvc`；Android 需要 `aarch64-linux-android`、`cargo-ndk` 4.1.2、NDK 30.0.16248370 和 API 29 工具链。

先构建代理：

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --locked --release --target x86_64-unknown-linux-musl -p ssh-proxy-agent
cargo xwin build --locked --release --target x86_64-pc-windows-msvc -p ssh-proxy-agent
cargo ndk -t arm64-v8a --platform 29 -- build --locked --profile android-cli -p ssh-proxy-agent
```

再构建客户端；构建时会自动嵌入代理：

```sh
cargo build --locked --release --target x86_64-unknown-linux-musl -p ssh-proxy-cli
cargo xwin build --locked --release --target x86_64-pc-windows-msvc -p ssh-proxy-cli
cargo ndk -t arm64-v8a --platform 29 -- build --locked --profile android-cli -p ssh-proxy-cli
```

设置 `SSH_PROXY_AGENT_BUNDLE=none` 可跳过内嵌代理。

Windows 原生构建时，可将 Windows 目标命令中的 `cargo xwin build` 换成 `cargo build`。

| 平台          | 产物目录                                    |
| ------------- | ------------------------------------------- |
| Linux x64     | `target/x86_64-unknown-linux-musl/release/` |
| Windows x64   | `target/x86_64-pc-windows-msvc/release/`    |
| Android ARM64 | `target/aarch64-linux-android/android-cli/` |
