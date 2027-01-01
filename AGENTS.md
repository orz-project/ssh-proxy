# SSH Proxy

SSH Proxy publishes and accesses TCP services through an existing SSH server and measures throughput, round-trip latency and jitter. It runs on Windows x64, Linux x64 and Android ARM64.

- **Client** (`ssh-proxy`, `ssh-proxy.exe` on Windows): a command-line program with an embedded WebUI. All platforms share one in-process Rust SSH/SFTP core. Release clients embed XZ-compressed relay executables at compression level 6 for all three targets.
- **Relay agent** (`ssh-proxy-agent`): a standalone Rust program that the client starts on the relay through the SSH server's exec channel. The SSH server carries the control stream and the reverse forwarding. The agent owns the fixed ports on the relay's loopback address and manages per-account state under `relay` using OS file locks and push IPC.

The client uses its in-process SSH/SFTP core and runs locally without external programs.

## Workspace layout

| Crate             | Package              | Contents                                                                                                                                                                                  |
| ----------------- | -------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/fs`       | `ssh-proxy-fs`       | Shared filesystem security checks (`is_android_platform_path`, `is_trusted_android_parent`, `check_private_regular_file`) and bounded OS file locking                                     |
| `crates/protocol` | `ssh-proxy-protocol` | Unversioned 10-byte framed protocol (`frame.rs`), strict JSON validation (`json.rs`), control payloads (`payload.rs`), and speed measurement (`speed.rs`)                                 |
| `crates/core`     | `ssh-proxy-core`     | Pure SSH engine: `transport/{stream,handler,shell,host_key,auth/keys}`, `install/{probe,managed,manual,relay,sftp}`, `session/{agent,control,forward}`, `lifecycle`, `supervisor/context` |
| `crates/app`      | `ssh-proxy-app`      | Client service layer: `TaskManager` (`manager/snapshot.rs`), `diagnostic.rs`, `errors/catalog.rs`, `request.rs`, `config.rs`, `logging.rs`, `ssh_config/{parser,expand,include_glob}`     |
| `crates/web`      | `ssh-proxy-web`      | Thin local WebUI adapter (`assets.rs`, `auth.rs`, `routes/api.rs`, `sse.rs`) embedding zero-build CSS (`assets/styles/`) and ES modules (`assets/scripts/`)                               |
| `crates/cli`      | `ssh-proxy-cli`      | Thin terminal adapter (`main.rs`, `runner.rs`, `args/i18n.rs`, `auth.rs`, `console/{input,completion,editor}.rs`, `locale.rs`, `output/{diagnostics,parse,progress,results}.rs`)          |
| `crates/agent`    | `ssh-proxy-agent`    | Standalone relay agent (`store/{secure_fs,registry}.rs`, `lifecycle.rs`, `session/active.rs`, `control.rs`, `ipc/{unix,windows}.rs`, `windows_security/{acl,fs}.rs`, `forward.rs`)        |

## Client usage

The subcommands are `interactive`, `web`, `publish`, `connect`, `list`, `kill`, `speed`, `config show` and `agent` (`check`, `install`). Run `ssh-proxy --help` or `ssh-proxy <command> --help` for options, examples and exit codes. CLI terminal text automatically selects simplified Chinese or English and uses four-space indentation for help entries and examples; WebUI text remains in simplified Chinese. `SSH_PROXY_LANG=zh` or `en` overrides the language (`auto` or unsupported values use environment detection). Otherwise, the first nonempty `LC_ALL`, `LC_MESSAGES` or `LANG` selects Chinese for a `zh` language tag and English for other locales, including `C` and `POSIX`. When these variables are absent, Windows uses the user's UI language and other platforms default to English. Language selection does not change JSON payloads, CLI flags or exit codes; remote diagnostics and authentication challenges retain their original text.

Help output is plain, untagged and uncolored, including root and nested CLI help, interactive `help` and the standalone agent's `--help`/`-h`; preserve its blank lines, four-space entry/example indentation and Unicode-aware description alignment. Other human-readable CLI output uses six terminal tags: `[I]` (info, cyan), `[+]` (success, green), `[D]` (debug, gray), `[W]` (warning, yellow), `[E]` (error, red) and `[?]` (prompt, magenta). Each block has one column-zero head with its tag followed by exactly one space; subsequent nonblank physical lines are untagged continuations indented by at least four spaces. Blocks contain no blank lines, and untrusted multiline diagnostics and authentication challenges cannot introduce column-zero tags. Style B key/value rows are colon-free, use four-space indentation and a two-space minimum gutter, and align values by Unicode display width; nested session headings use four spaces and their key/value rows use eight spaces. Error codes are suffixed to the block title as `[CODE]`; human errors and argument errors have no hint or `--help` footer. Version output remains `[I]`, successful results use `[+]`, and prompts use `[?]` without an added newline. The standalone relay agent follows the same block contract for human errors and preserves plain help and `[I]` version output. Progress, warnings, errors and authentication prompts go to stderr; requested help, version and results go to stdout. Color only the tag and check color support independently for each stream, with nonempty `NO_COLOR`, `TERM=dumb` or redirection disabling colors. File and WebUI logs retain the separate four-tag `LogTag` contract (`[I]`, `[D]`, `[W]`, `[E]`), including per-line tagging and no ANSI colors in file or copied/exported logs. JSON (including error hints), control frames and machine-readable agent/probe output (including `digest`) are never tagged, colored or reformatted by terminal helpers.

`ssh-proxy interactive` enters the built-in command prompt on Windows, Linux and Android with Tab completion for commands, options, fixed values and local paths. Up/Down browses up to 500 submitted commands kept only in memory for that session, including invalid commands for correction; blank lines and consecutive duplicates are ignored. Authentication input is never added to command history, and no history file is written. It requires terminal stdin and stdout. Global options set session defaults, overridden by explicit per-command values. Windows also enters this prompt when launched without arguments into its own console. Ordinary CLI invocation remains unchanged; no Shell completion scripts are needed for the built-in prompt.

The interactive editor normalizes pasted and quoted line separators to spaces before rendering or recording history. Pasting never executes a command before Enter and cannot introduce a new physical terminal line.

Use `--relay [USER@]HOST[:PORT]` or `--relay ALIAS` for the SSH destination (default port 22). `--local <[HOST:]PORT>` specifies the target service for `publish` and the local listener for `connect`. The host defaults to `127.0.0.1` when only a port is given. Enclose IPv6 addresses in brackets, e.g. `--local "[::1]:8080"`. `publish`, `connect`, `kill` and `speed` use `--proxy-port` for the relay's loopback proxy port.

`--json` is a global option: `publish`/`connect` stream JSON Lines (`{"type":"state"|"warning"|"error"|"auth"|"result",...}`), one-shot task commands end with a `result` line, `web --json` prints its startup URL as one JSON line, and `config show --json` emits only the raw config object with null fields, without path metadata or terminal notes. Human-readable `config show` is compact, omits null fields, prints fields to stdout and the configuration path to stderr.

`publish` can install the embedded relay agent into the SSH user's `~/.ssh-proxy/bin` after confirmation. `publish --install-agent` grants first-install consent up front. `ssh-proxy-agent digest` lets `publish` skip SFTP downloads when the remote SHA-256 already matches; a mismatch triggers an atomic update of the managed agent. `connect` uses the installed agent. A custom `--relay-agent-path` uses a manually managed agent. The relay platform and shell (POSIX, PowerShell or cmd) are detected automatically on each connection.

`kill` requires one target scope: `--proxy-port <PORT>`, `--session <SESSION_ID>` or `--all`.

`ssh-proxy web` defaults to `127.0.0.1:8787` and prints a browser URL with `#token=<capability>`. Use `web --port 0` to pick a free port. The `--host` and `--disable-auth` options require `--unsafe` or `"unsafe": true` in `config.json`. Multi-tab session token authentication (up to 16 LRU sessions verified in constant time) is enabled by default. Use `--disable-auth` or `"disable_auth": true` to disable it.

The CLI and WebUI resolve destinations and list aliases from `~/.ssh/config` first, then on Linux from `/etc/ssh/ssh_config` and its includes. If the system file is absent, Linux loads `/etc/ssh/ssh_config.d/*.conf` directly. The `config.json` fields are `log_level`, `known_hosts`, `identity`, `retry`, `retry_delay`, `web_port`, `host`, `unsafe` and `disable_auth`. Explicit command-line values take precedence. File logs are appended to `ssh-proxy.log` next to the configuration file.

The WebUI:

- has 连接, 任务, 日志 and 设置 pages rendered with modular CSS (`assets/styles/*.css`), native ES modules (`assets/scripts/*.js`, `assets/scripts/views/*.js`, `assets/scripts/views/{connections,tasks}/*.js`), and keyed DOM reconciliation;
- receives incremental SSE updates (`snapshot`, `task_upsert`, `task_remove`, `log_append`, `logs_clear`) with lag-snapshot recovery;
- resolves SSH aliases for each task and saves global settings in `config.json`. Changes to the Web listener and authentication apply at the next launch;
- has responsive layouts, with CSS breakpoints at 1100, 900, 760 and 480 px.

## Localization implementation

- Client-owned CLI and shared app messages use `rust-i18n` 4.2.4, compiled and embedded centrally by `ssh-proxy-app` from seven catalogs in `crates/app/locales/`: `app.yml`, `app-diagnostics.yml`, `app-manager.yml`, `cli-help.yml`, `cli-auth.yml`, `cli-output.yml` and `web-cli.yml`. Do not add parallel Chinese/English literals in production Rust.
- Catalogs are flat `_version: 2` YAML with matching `zh`/`en` keys and `%{name}` interpolation markers. Use `Language::text` / `Language::message` for local presentation and `LocalizedText::key` / `LocalizedText::message` for diagnostics that cross layers; use `LocalizedText::wrap` to interpolate an inner bilingual diagnostic without flattening its language.
- Select the locale explicitly; never change the process-global rust-i18n locale. Paths, hosts, remote diagnostics and authentication challenges remain literal interpolation values. JSON/control data bypass terminal translation; WebUI and existing serialized Chinese defaults stay unchanged.

## Toolchain

- `[workspace.package]` inherited by all seven workspace crates.
- Always build with `--locked`.
- Linux x64 release clients and relay agents statically link musl and need neither glibc nor a separate musl installation at runtime. On Debian/Ubuntu build hosts, install `musl-tools` with `sudo apt install musl-tools` and add the Rust target with `rustup target add x86_64-unknown-linux-musl`.
- Android builds use `cargo-ndk` 4.1.2, Android NDK 30.0.16248370 and API level 29. For `aarch64-linux-android`, `.cargo/config.toml` sets the API 29 NDK clang linker and links with 16 KB maximum and common page sizes.

## Build

Build `ssh-proxy-agent` for the three targets first by running the corresponding commands with `-p ssh-proxy-agent`. On Linux, `cargo xwin build` can build the MSVC target. When Cargo builds a release client, `crates/cli/build.rs` reads the raw executables in `target/`, compresses them as XZ at compression level 6, and embeds them with their original sizes and SHA-256 digests. `SSH_PROXY_AGENT_BUNDLE` can point to a directory containing the raw files `linux-x86_64`, `windows-x86_64.exe` and `android-aarch64`. Relative paths start at the workspace root. Set it to `none` for a build without embedded agents. The debug build omits embedded agents by default.

```sh
# Linux x64 (static musl)
cargo build --locked --release --target x86_64-unknown-linux-musl -p ssh-proxy-cli

# Windows x64 (MSVC)
cargo build --locked --release --target x86_64-pc-windows-msvc -p ssh-proxy-cli

# Android (arm64-v8a)
cargo ndk -t arm64-v8a --platform 29 -- build --locked --profile android-cli -p ssh-proxy-cli
```

| Platform      | Rust target                 | Output directory                            |
| ------------- | --------------------------- | ------------------------------------------- |
| Windows x64   | `x86_64-pc-windows-msvc`    | `target/x86_64-pc-windows-msvc/release/`    |
| Linux x64     | `x86_64-unknown-linux-musl` | `target/x86_64-unknown-linux-musl/release/` |
| Android ARM64 | `aarch64-linux-android`     | `target/aarch64-linux-android/android-cli/` |

The `release` profile uses `opt-level = "s"`, fat LTO, `codegen-units = 1`, symbol stripping and `panic = "unwind"`. The `android-cli` profile inherits `release` and overrides `panic = "abort"`.

Distribute the raw client and standalone relay agent executables directly, without external XZ compression or a decompression step before execution. XZ is used only for the client's embedded relay data. Neither build-time compression nor runtime decompression requires an external `xz` program.

## Test

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --target x86_64-unknown-linux-musl --all-targets -- -D warnings
cargo test --locked --workspace --target x86_64-unknown-linux-musl
node --test crates/web/tests/*.test.cjs

# Linux reliability tests use a debug agent before the release builds.
CARGO_BUILD_TARGET=x86_64-unknown-linux-musl cargo build --locked -p ssh-proxy-agent
CARGO_BUILD_TARGET=x86_64-unknown-linux-musl python3 tests/openssh-reliability.py target/x86_64-unknown-linux-musl/debug/ssh-proxy-agent --cycles 1000 --evidence /tmp/spx-reliability

# Run after building the static Linux release client and relay agent.
output=target/x86_64-unknown-linux-musl/release
python3 tests/interactive-smoke.py "$output/ssh-proxy"
python3 tests/openssh-smoke.py "$output/ssh-proxy" "$output/ssh-proxy-agent" --embedded
```

- `crates/web/tests/*.test.cjs` imports the WebUI ES modules directly in Node. Tests are grouped into session bootstrap, connections/settings validation, keyed DOM reconciliation, state reducers, SSE and auth dialogs; shared browser mocks live in `helpers.cjs`.
- Rust unit tests are centralized per crate under `src/tests/` mirroring production modules (with a single `src/tests.rs` for single-module crates like `crates/fs`), loaded once from each crate root with `#[cfg(test)] mod tests;` (and platform gates where needed). Tested internal items are widened to `pub(crate)` (gated with `#[cfg(test)]` when test-only).
- Linux release checks use `readelf -W -l -d` to reject a program interpreter (`INTERP`) or shared library dependencies (`NEEDED`) in either executable.
- `interactive-smoke.py` checks plain root/nested help in both languages and standalone agent help (using `--agent` or a sibling executable when present), while keeping versions and argument errors tagged. It also exercises real Tab input, mid-token editing, quoted paths, command recovery, in-session Up/Down history and draft restoration, history isolation and terminal-mode restoration through a Unix PTY without SSH. Only exact, explicitly expected help blocks are exempt from its strict block checks; input echoes, prompts and runtime output remain checked.
- `crates/app/src/tests/i18n.rs` checks catalog key/interpolation parity, duplicate keys, explicit-locale isolation and literal interpolation. CLI locale tests cover language detection and output adapters.
- `openssh-smoke.py` exercises the CLI and the agent against an isolated loopback OpenSSH server. `--embedded` also exercises first-install consent, `digest` skip, and hash-based atomic updating.
- `openssh-reliability.py` starts five isolated loopback OpenSSH servers. It then runs `cargo test --locked -p ssh-proxy-core --test openssh_reliability -- --ignored --nocapture` for a direct connection and a connection through four jump hosts. The output is written to `reliability.log` in the `--evidence` directory.
- Both Python scripts share fixtures and metrics helpers from `tests/openssh_harness.py` and need `sshd` and `ssh-keygen` from OpenSSH. The reliability script also needs `cargo`.
- The control protocol tests in `crates/protocol/src/tests.rs` use hardcoded byte strings for the Hello and Error golden frames.
