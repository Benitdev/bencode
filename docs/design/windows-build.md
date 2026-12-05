# Windows Build Plan

Status: approved design, ready for Milestone 1.

## Locked-in decisions

| Area | Decision |
| :--- | :--- |
| **Target** | `x86_64-pc-windows-msvc` (runs natively on Intel/AMD x64 and under Prism emulation on Windows ARM64). `aarch64-pc-windows-msvc` can be added later in the release matrix without code changes. |
| **Packaging** | NSIS `.exe` installer (`BenCode-x64-setup.exe`, per-user install under `%LOCALAPPDATA%\Programs\BenCode`, no UAC prompt) plus `BenCode-x64.zip` for portable use and self-update. |
| **Scope** | Full feature parity across staged, CI-verified milestones (including Sounds, Toast notifications, System Tray, Global Hotkey, Floating Bot window, WebView2 parity, `pty_host` ConPTY daemon, and Computer Use). |
| **Code signing** | Unsigned initially (with Windows SmartScreen first-launch instructions in release notes and `site/index.html`, matching macOS without a Developer ID). Azure Trusted Signing can be enabled later. |
| **Verification** | GitHub Actions (`windows-latest`) for CI (`check`, `clippy`, `test`) and `workflow_dispatch` installer artifacts for manual testing on Windows. |

---

## Current state audit

BenCode already has strong cross-platform foundations:

- **GPUI & renderer:** `gpui-pre-platform = 0.3.14` automatically pulls `gpui-pre-windows` (DirectX 11 + DirectWrite + `windows-manifest`) on Windows. The vendored `vendor/gpui-pre-apple` and `vendor/gpui-pre-macos` patches are macOS-only.
- **`bencode-ui`:** Already includes `Platform::Windows`, platform-aware key labels (`typography/keys.rs`), Windows ConPTY support via `alacritty_terminal` (`terminal/pty.rs`), and macOS gates on `frost.rs` and `dropper.rs`. Only default UI/mono fonts (`theme/mod.rs`) hardcode Apple system font names.
- **In-app browser (`wry` 0.57):** Supports WebView2 on Windows; `src/browser/page.rs` and `src/ui/browser_pane.rs` already contain `#[cfg(not(target_os = "macos"))]` branches that parent to the window and hide when `browser.obscured` is true.
- **macOS-only subsystems:** `computer_use`, `bot_menu_bar`, `hotkey`, `notifications`, `sounds`, `native_glass`, `native_window`, `gpu_trim`, and `terminal_process` already have `#[cfg(target_os = "macos")]` gates or stubs.
- **Unconditional Unix compile blockers:** Local IPC (`UnixListener`/`UnixStream`, `libc::kill`), file locking (`libc::flock`), process CPU tracing (`libc::getrusage`), `pty_host`, `updater.rs`, and one un-gated `OpenOptionsExt` import in `agy_accounts.rs`.
- **Runtime / UX blockers:** Direct `HOME` lookups (unset on Windows; needs `USERPROFILE` / `%APPDATA%` / `%LOCALAPPDATA%`), hardcoded `cmd-*` keybindings, missing Windows caption controls (`Min`/`Max`/`Close`), `.exe`/`.cmd` binary resolution, console window flashes (`CREATE_NO_WINDOW`), and process-tree termination (Job Objects).

```mermaid
flowchart TD
    M1["Milestone 1: Compile Green & Windows CI\n(IPC, File Lock, CPU trace, Updater split, ci.yml)"]
    M2["Milestone 2: Core Runtime, UX & Agent CLIs\n(Paths/HOME, Fonts, Titlebar, Shortcuts, CLI/Git/JobObject)"]
    M3["Milestone 3: NSIS .exe, Self-Update & Release CI\n(icon.ico, build.rs, NSIS, latest.json, release.yml)"]
    M4["Milestone 4: Desktop Native Parity\n(Sounds, Toast, Tray, Hotkey, Floating Bot, WebView2)"]
    M5["Milestone 5: Terminal Daemon Parity\n(pty_host ConPTY + Named Pipes, Toolhelp32)"]
    M6["Milestone 6: Computer Use on Windows\n(WGC/DXGI Capture, SendInput, UI Automation)"]

    M1 --> M2 --> M3 --> M4 --> M5 --> M6
```

Every milestone lands as 1–2 small PRs while keeping `check` (macOS), `check-linux-host` (Linux), and `check-windows` (Windows) green on CI. `bencode-host` stays Unix-only (remote SSH server daemon).

---

## Milestones

### Milestone 1 — Compile Green & Windows CI (`windows-latest`)

Goal: `cargo check --locked`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked` pass on `windows-latest` for `bencode`, `bencode-core`, and `bencode-ui`.

| Task | Files | Details |
| :--- | :--- | :--- |
| **1.1 Shared local IPC layer** | `src/ipc.rs` (new), `src/mcp/bridge.rs`, `src/app_cli/server.rs`, `src/remote/askpass.rs` | Keep `UnixListener`/`UnixStream` + `0o600` on Unix. On Windows, bind `127.0.0.1:0` (explicit loopback avoids Windows Firewall prompts) and store the port in the endpoint file; all three callers already authenticate with per-process random tokens. Provide `is_pid_running(pid)` (`kill(pid, 0)` on Unix; `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `GetExitCodeProcess` on Windows). |
| **1.2 Cross-platform file lock** | `src/app/in_flight.rs` | Replace `libc::flock` with `File::try_lock()` (or `LockFileEx` with `LOCKFILE_EXCLUSIVE_LOCK \| LOCKFILE_FAIL_IMMEDIATELY`). |
| **1.3 Gate `pty_host` for initial bring-up** | `src/pty_host/{mod.rs,host.rs,attach.rs}` | Gate the Unix PTY implementation with `#[cfg(unix)]`; on Windows return a clean fallback so `src/ui/terminal_pane/mod.rs` spawns shells directly via `bencode-ui` ConPTY until Milestone 5. |
| **1.4 Remaining compile blockers** | `src/startup_trace.rs`, `crates/bencode-core/src/harness/agy_accounts.rs`, `src/updater.rs` | Use `GetProcessTimes` for `cpu_ms()` on Windows; add `#[cfg(unix)]` around `OpenOptionsExt` in `agy_accounts.rs`; separate macOS `.app`/`plutil`/`codesign`/`/bin/sh` code in `updater.rs` behind `#[cfg(target_os = "macos")]`. |
| **1.5 Windows dependencies** | `Cargo.toml`, `crates/bencode-core/Cargo.toml` | Add minimal `[target.'cfg(target_os = "windows")'.dependencies]`: `windows-sys` (scoped features only) and `dunce` (already in `Cargo.lock`). |
| **1.6 Windows CI job** | `.github/workflows/ci.yml` | Add `check-windows` (`runs-on: windows-latest`) running check, clippy (`-D warnings`), and tests for `bencode`, `bencode-core`, and `bencode-ui`. Fix unit tests that hardcode `/tmp` or `/bin/sh`. |

---

### Milestone 2 — Core Runtime, Windows UX & Agent CLI Reliability

Goal: `bencode.exe` launches cleanly with native Windows UX, no flashing console windows, and reliable Agent CLI, Git, Terminal, Editor, Inbox, and Remote SSH flows.

| Task | Files | Details |
| :--- | :--- | :--- |
| **2.1 Unified `home_dir()` & data paths** | `crates/bencode-core/src/paths.rs`, `src/storage.rs`, ~30 `var_os("HOME")` call sites | Add `bencode_core::paths::home_dir()` (Unix: `HOME`; Windows: `USERPROFILE` → `HOMEDRIVE`+`HOMEPATH` → `HOME`). Set Windows `data_dir()` to `%APPDATA%\BenCode`, `logs_dir()` to `%LOCALAPPDATA%\BenCode\logs`, and `runtime_dir()` to `%LOCALAPPDATA%\Temp\bencode`. Replace every raw `var_os("HOME")` and `"/"` fallback. |
| **2.2 Windows system fonts** | `crates/bencode-ui/src/theme/mod.rs`, `src/ui/artifacts.rs` | Use `Segoe UI` and `Cascadia Mono` (fallback `Consolas`) on Windows instead of `.SystemUIFont` / `.AppleSystemUIFontMonospaced`. |
| **2.3 Window chrome, titlebar & subsystem** | `src/main.rs`, `src/ui/titlebar/mod.rs`, `src/ui/titlebar/bot.rs`, `src/ui/rail/mod.rs` | Drop left `TRAFFIC_LIGHT_SPACE` on Windows. Render right-side caption buttons (`Min`, `Max/Restore`, `Close`) with `WindowControlArea::Min / Max / Close` for Windows 11 Snap Layouts. Add a compact app menu button on the left (Settings, Check for Updates, Show Logs, Quit) since Windows has no global menu bar. Add `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` in `src/main.rs`. |
| **2.4 Suppress console window flashes** | `crates/bencode-core/src/process_ext.rs` (new) + background `Command::new` sites | Add a `.no_window()` helper setting `creation_flags(0x08000000)` (`CREATE_NO_WINDOW`) on Windows for both `std::process::Command` and `tokio::process::Command` (`git`, `gh`, `curl`, `ssh`, harness CLIs, probes). |
| **2.5 Cross-platform shortcuts** | `src/app/commands.rs`, `src/app/command_catalog.rs`, tooltips in `src/ui/` | Migrate `"cmd-..."` bindings to `"secondary-..."` using `KeyBinding::load` (Command on macOS, Control on Windows). Add `alt-f4` window close on Windows. Replace hardcoded `⌘`/`⌥`/`⌃` strings in tooltips and hints with platform-formatted labels via `bencode_ui::typography::keys`. |
| **2.6 CLI discovery, `.cmd` shims & Job Objects** | `crates/bencode-core/src/login_path.rs`, `harness/resolver.rs`, `harness/process.rs`, `git_cli.rs`, `src/github.rs`, `src/external_editor.rs` | - `login_path.rs`: return `env::var_os("PATH")` directly on Windows (no `/bin/sh -ilc`).<br>- Resolver: search `PATHEXT` (`.exe`, `.cmd`, `.bat`) across `PATH` plus `%APPDATA%\npm`, `%LOCALAPPDATA%\Programs`, `%USERPROFILE%\.local\bin`, `%USERPROFILE%\.cargo\bin`, `%USERPROFILE%\scoop\shims`, `Program Files\Git\cmd`, `Program Files\GitHub CLI`.<br>- Prefer native `.exe` or direct `node.exe <script.js>` when detecting npm `.cmd` wrappers to avoid `cmd.exe` escaping bugs and the 8191-char command-line limit.<br>- `harness/process.rs`: attach a **Windows Job Object** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) to each agent child so stopping a turn terminates all descendants cleanly. |
| **2.7 HTTP (`curl.exe`), paths, credentials, SSH & shell** | `crates/bencode-core/src/http.rs`, `src/rate_limits/`, `src/remote/setup.rs`, `src/notifications.rs`, `crates/bencode-ui/src/terminal/pty.rs` | - Verify `curl.exe` stdin `--config -` quoting (escape `\` in Windows `output = "..."` paths).<br>- Use `dunce::canonicalize` to avoid `\\?\` UNC prefixes and normalize case-insensitive path checks.<br>- Read Windows credential files in `rate_limits/claude.rs` (`%USERPROFILE%\.claude\.credentials.json`) and `opencode.rs`.<br>- Remove local `Command::new("sh")` check in `src/remote/setup.rs` (use Windows OpenSSH `ssh.exe` directly); replace `Command::new("open")` in `src/notifications.rs` with `cx.open_url` / `ShellExecuteW`.<br>- Default ConPTY shell order: `pwsh.exe` → `powershell.exe` → `cmd.exe`. |

---

### Milestone 3 — NSIS `.exe` Installer, Self-Update & Release Pipeline

Goal: Pushing a `vX.Y.Z` tag (or running `workflow_dispatch`) produces `BenCode-x64-setup.exe` and `BenCode-x64.zip` signed with `minisign` in `latest.json`.

| Task | Files | Details |
| :--- | :--- | :--- |
| **3.1 Windows icon & EXE metadata** | `packaging/windows/icon.ico`, `build.rs` (new), `Cargo.toml` | Generate multi-size `icon.ico` (16/24/32/48/64/128/256px) from `packaging/macos/icon-1024.png`. Embed icon and version/product metadata into `bencode.exe` via `winresource` in `build.rs` on Windows targets. |
| **3.2 NSIS installer & portable zip** | `packaging/windows/installer.nsi`, `packaging/windows/bundle.ps1` | Per-user install to `%LOCALAPPDATA%\Programs\BenCode` (no UAC), Start Menu shortcut stamped with AppUserModelID `com.benitdev.bencode` (required for Toast notifications), optional Desktop shortcut, Add/Remove Programs entry + Uninstaller. Emit `BenCode-x64-setup.exe`, `BenCode-x64.zip`, `.sha256`, and `.minisig`. |
| **3.3 Self-update on Windows** | `src/updater.rs` | Set `platform_key()` to `windows-x86_64`. Download `BenCode-x64.zip`, verify `minisign` signature against `BENCODE_UPDATE_PUBKEY`, extract `bencode.exe.new` beside the running binary, rename running `bencode.exe` → `bencode.exe.old`, move `bencode.exe.new` → `bencode.exe`, relaunch, and clean up `bencode.exe.old` on next startup. |
| **3.4 Release workflow & docs** | `.github/workflows/release.yml`, `site/index.html`, `docs/releasing.md` | Split `release.yml` into `macos` (`macos-latest`), `windows` (`windows-latest`), and `publish` (`ubuntu-latest`, merging `latest.json` across `darwin-*` and `windows-x86_64`). Add Windows SmartScreen first-launch instructions for unsigned builds. Allow `workflow_dispatch` to run a fast Windows-only trial build. |

---

### Milestone 4 — Desktop Native Parity

Goal: Bring Windows native desktop UX to parity with macOS.

| Task | Files | Windows implementation |
| :--- | :--- | :--- |
| **4.1 Sounds (cues)** | `src/sounds/mod.rs` | `src/sounds/synth.rs` is already pure Rust; play rendered WAV buffers asynchronously via `PlaySoundW(SND_MEMORY \| SND_ASYNC \| SND_NODEFAULT)`. |
| **4.2 Native Toast notifications** | `src/notifications.rs`, `src/app/alerts.rs` | WinRT `ToastNotificationManager` using AUMID `com.benitdev.bencode` registered by the NSIS installer; clicking a toast focuses BenCode and opens the target thread or reminder. |
| **4.3 Floating Bot window** | `src/ui/native_window.rs`, `src/ui/bot_float/mod.rs` | Implement `make_floating_panel` (`WS_EX_TOPMOST \| WS_EX_TOOLWINDOW`, `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`), `order_out` / `is_ordered_out` (`ShowWindow(SW_HIDE)` / `IsWindowVisible`), `display_under_pointer` (`GetCursorPos` + `MonitorFromPoint`), and `activate_app` (`SetForegroundWindow`). |
| **4.4 Global summon hotkey** | `src/hotkey.rs`, `src/app/summon.rs` | Dedicated message-only window (`HWND_MESSAGE`) thread calling `RegisterHotKey` / `UnregisterHotKey` and forwarding `WM_HOTKEY` to toggle the Floating Bot. |
| **4.5 System tray (Bots)** | `src/bot_menu_bar.rs`, `src/app/bot_menu_bar.rs` | `Shell_NotifyIconW` (or `tray-icon`) rendering bitmaps from `bots/figure.rs`'s software rasterizer; left-click toggles Floating Bot, right-click lists Bots and Quit. |
| **4.6 In-app Browser (WebView2) parity** | `src/browser/page.rs`, `src/browser/mod.rs` | Configure `WebContext` with `user_data_folder` under `%LOCALAPPDATA%\BenCode\webview2`, detect missing WebView2 Runtime cleanly, and implement `is_loading`, `has_keys`, `reload_from_origin`, and HTTP auth via `WebViewExtWindows` / `ICoreWebView2`. |
| **4.7 Antigravity account switching** | `crates/bencode-core/src/keychain.rs`, `crates/bencode-core/src/harness/agy_accounts.rs` | Match where `agy` persists credentials on Windows (Windows Credential Manager vs user profile files) and wire read/write/switch support. |

---

### Milestone 5 — Terminal Daemon Parity (`pty_host` & Foreground Process)

Goal: Terminal tabs survive app restarts/updates and show the running foreground process chip just like macOS.

| Task | Files | Details |
| :--- | :--- | :--- |
| **5.1 `pty_host` on Windows** | `src/pty_host/{mod.rs,host.rs,attach.rs}` | Run `bencode.exe --pty-host` detached (`DETACHED_PROCESS \| CREATE_NEW_PROCESS_GROUP`) hosting ConPTY shells (`CreatePseudoConsole` / `alacritty_terminal::tty`) over user-scoped Windows Named Pipes (`\\.\pipe\bencode-pty-<hash>`). Use Console VT mode (`ENABLE_VIRTUAL_TERMINAL_INPUT` / `ENABLE_VIRTUAL_TERMINAL_PROCESSING`) in `attach.rs`. |
| **5.2 Foreground process detection** | `src/terminal_process.rs` | Walk child processes of each tab's shell PID via `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` to report the active leaf command (`cargo`, `npm`, `node`, `pytest`, etc.) and warn before closing busy tabs. |

---

### Milestone 6 — Computer Use on Windows

Goal: Implement `bencode --computer-use-mcp` on Windows with the same MCP tool surface as macOS (`computer_displays`, `computer_screenshot`, `computer_mouse`, `computer_key`, `computer_type`, `computer_windows`, `computer_window`, `computer_ui`, `computer_open_app`, `computer_batch`).

| Capability | macOS backend | Windows backend |
| :--- | :--- | :--- |
| **Displays & capture** | `CGDisplay` + `ScreenCaptureKit` | `EnumDisplayMonitors` + Windows.Graphics.Capture / DXGI Desktop Duplication (BitBlt fallback). |
| **Window enumeration & control** | `CGWindowListCopyWindowInfo` + `AXUIElement` | `EnumWindows`, `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`, `SetForegroundWindow`, `ShowWindow`, `MoveWindow`. |
| **Mouse & keyboard input** | `CGEventPost` | Win32 `SendInput` (`INPUT_MOUSE`, `INPUT_KEYBOARD`, `KEYEVENTF_UNICODE`). |
| **Accessibility outline & actions** | `AXUIElement` | Windows UI Automation (`IUIAutomation`, `IUIAutomationElement`, `InvokePattern`, `ValuePattern`). |
| **App launching** | `NSWorkspace` / `/usr/bin/open` | `ShellExecuteW` / `shell:AppsFolder\...`. |

---

## PR roadmap

1. **PR 1 (Milestone 1):** `src/ipc.rs`, cross-platform `in_flight.rs` lock, `startup_trace.rs`, Unix gates on `pty_host`/`updater`/`agy_accounts`, `check-windows` job in `.github/workflows/ci.yml`.
2. **PR 2 (Milestone 2A):** `home_dir()` / Windows data & log dirs, Windows fonts, `CREATE_NO_WINDOW`, `secondary-` shortcuts & platform labels, Windows titlebar controls & app menu, `windows_subsystem = "windows"`.
3. **PR 3 (Milestone 2B):** `login_path.rs`, Windows CLI resolver (`PATHEXT`, npm `.cmd` handling), Job Objects in `harness/process.rs`, `http.rs`/`external_editor.rs`/`remote`/`rate_limits`/ConPTY shell defaults.
4. **PR 4 (Milestone 3):** `icon.ico`, `build.rs`, `packaging/windows/` (NSIS `.exe` + `.zip`), Windows `updater.rs` self-update, `release.yml` + `site/index.html` + `docs/releasing.md`.
5. **PR 5 (Milestone 4):** Sounds (`PlaySoundW`), Toast notifications, Floating Bot Win32 helpers, Global Hotkey, System Tray, WebView2 parity, Antigravity accounts.
6. **PR 6 (Milestone 5):** `pty_host` ConPTY + Named Pipes, `terminal_process.rs` (`Toolhelp32`).
7. **PR 7 (Milestone 6):** `computer_use` Windows backend.

---

## Verification checklist (once `.exe` artifacts ship from Actions)

- [ ] `check-windows` CI job passes (`check`, `clippy -D warnings`, `test`).
- [ ] `BenCode-x64-setup.exe` installs per-user without UAC (after SmartScreen *More info → Run anyway*).
- [ ] App launches with no flashing console window, correct Taskbar/Start Menu icon, and data stored in `%APPDATA%\BenCode`.
- [ ] Titlebar drag, double-click maximize, Min/Max/Close buttons, and Windows 11 Snap Layouts work at 100% and 150% DPI.
- [ ] `Ctrl+K`, `Ctrl+T`, `Ctrl+W`, `Ctrl+P`, `Ctrl+Shift+P`, `Ctrl+B`, `Ctrl+J`, `Ctrl+,` work and tooltips show `Ctrl+…`.
- [ ] End-to-end turns succeed with Claude Code, Codex, and Antigravity (including npm `.cmd` installs); stopping a turn leaves no orphan child processes in Task Manager.
- [ ] Git Changes / Diff / Worktrees run without flashing `git.exe` consoles; UTF-8 paths and spaces work cleanly.
- [ ] Integrated PowerShell terminal, WebView2 in-app browser, and Bot `bencode app` calls work end-to-end.
- [ ] Sounds, Toast notifications (click-to-focus), System Tray, and Global Hotkey work cleanly.
- [ ] Self-update upgrades cleanly between two trial versions, removes `bencode.exe.old`, and (after PR 6) preserves running terminal sessions across restart.
