
## 技术文档索引

详细的开发、构建、发布与实现细节放在 `docs/`（本文件只收录开发约束与关键坑，展开内容查那里）：

- [`docs/technical.md`](docs/technical.md) — 完整技术文档，涵盖：项目定位 / 目录结构 / 核心模块职责（`config`·`display`·`process`·`monitor`·`scaling`·`settings`·`i18n`·`main`·`tray_win`）/ 配置处理（`.valbak` 备份与幂等改写）/ 自动模式监控流程 / 构建（含跨平台 `cargo check`）/ 发布脚本 `scripts\release.ps1`（含 `-Pack`）/ VMProtect 发布注意事项 / 拉伸实现说明 / `%APPDATA%\valstretch\settings.json` 设置文件。
- 根目录 `README.md` 面向普通用户，与上述文档分工不同：改用户向文案看 README，改实现细节看 `docs/`。

## 项目规则（最高优先级）

- 禁止使用 GPU 渲染路径。
- 禁止编写兼容性或 fallback 代码。

### i18n

- 开发时仅更新 `assets/i18n/zh-CN.toml`（中文）语言文件，除非用户明确指定需要更新全部的 i18n，这是为了开发期间加快主功能开发速度，减少非必要的 Token 消耗。
- **关键约束**：`build.rs` 的 `verify_translations()` 会在编译期校验 `zh-CN.toml` 与 `en.toml` 的 **key 集合完全一致**（多/少一个 key 都会让 `cargo build` / `cargo test` panic）。因此「仅更新 zh-CN」针对的是**改文案（值）**；**新增 key 时必须同时在两个文件加同一 key**，否则构建失败。
- i18n 由 `src/i18n.rs` 实现：两个 toml 在编译期经 `include_str!` 嵌入，`LazyLock` 解析为扁平 dotted-path 的 `HashMap`。查找走 `i18n::t(lang, "a.b.c")`，带插值的走 `tr(lang, key, &["v1","v2"])`（`{0}`/`{1}` 占位）。缺 key 会直接 panic，不会静默回退。

## 构建与运行

仅 Windows 是真正的目标平台（VALORANT 仅运行于 Windows）。

```powershell
cargo run                                  # debug 运行（Windows，需 MSVC 工具链）
cargo build --release                      # release 构建 → target/release/valstretch.exe
cargo test --no-default-features --lib     # 核心逻辑单测，跨平台，无 GUI/系统库依赖
cargo check --target x86_64-pc-windows-gnu # Linux/WSL 类型检查（需先 rustup target add）
```

- 在 Linux/WSL 上直接 `cargo build`（带 GUI）会因 `fontconfig`（slint 依赖）失败。用 `--no-default-features --lib` 或交叉 `check` 绕过；`RUST_FONTCONFIG_DLOPEN=1` 对当前 slint 版本无效，不要用它。
- `cargo test --no-default-features --lib` 同时跑 `config.rs` 的 ini 单测和 `i18n.rs` 的 key 对齐/插值单测。

## 架构

- **两个 crate**：lib crate 名为 `vs`（不是 `valstretch`），由 `src/lib.rs` 重新导出全部模块；bin crate 名为 `valstretch`，需要 feature `gui`（默认启用）。
- **UI 真相来源是 `.slint` 文件**：`build.rs` 用 `slint_build::compile("ui/app-window.slint")` 编译；`app-window.slint`（66KB，主界面）/ `components.slint`（共享组件）/ `theme.slint`（主题常量）。改 UI 即改这些文件。
- **逻辑/UI 解耦**：`src/lib.rs` 下 config / display / monitor / process / scaling / settings / i18n 全部与界面无关，可在任意平台编译测试。`src/main.rs`（~75KB）是 Slint↔logic 桥接层：UI 回调、Win32 toast 窗口、DWM 圆角、字体注册、托盘图标、原生文件夹选择对话框（rfd）。
- **核心流程**：定位 `GameUserSettings.ini` → 备份（`.valbak`）→ 改写为拉伸配置（`ResolutionSize*`、`WindowPos*`、`bShouldLetterbox`、`FullscreenMode=2` 等，**幂等且保留 CRLF**）→ 切换桌面分辨率（`ChangeDisplaySettingsEx`）。自动模式下 `monitor.rs` 后台轮询 `VALORANT-Win64-Shipping.exe`，启动即应用、退出即还原。
- **`src/scaling.rs`**：通过 `LoadLibraryA("nvapi64.dll")` 原始 NVAPI FFI 调用，仅限 NVIDIA，所有错误非致命（失败不影响主流程）。

## 关键约束与坑

- Slint 锁定为 `renderer-software` + `backend-winit`（对应顶部「禁止 GPU 渲染」），改 Slint feature 时不要启用任何 GPU renderer。
- 托盘由 `src/tray_win.rs` 原生 Win32 自实现（专用线程 + message-only 窗口 + `Shell_NotifyIconW` + `CreatePopupMenu`），**不依赖 `tray-icon` crate**。`NOTIFYICONDATAW.cbSize` 必须显式设为 `sizeof`（上游 tray-icon 至今用 `..mem::zeroed()` 致 cbSize=0，图标加不上——这正是当初本地 vendor 那份补丁的内容，现已内化）。改托盘行为看 `src/tray_win.rs`。
- 字体注册用 `slint::fontique_08::shared_collection()`（Slint 1.16+ 移除了旧 `register_font_from_memory`），对应 `unstable-fontique-08` feature。
- DWM 窗口圆角通过 `raw-window-handle` 取 HWND 实现，**不**用 `FindWindowW`；toast 窗口则用 `FindWindowW` 按标题 `"VS-Toast"` 定位。
- **生效的 `GameUserSettings.ini` 按区服相反**（实测，勿改回单一目标）：国服（Tencent）走账户快照 `Config\<GUID>\WindowsClient\GameUserSettings.ini`，`<GUID>` 由 `WindowsClient/RiotLocalMachine.ini` 的 `LastKnownUser` 前缀匹配（覆盖 `-ap`/`-alpha1` 等后缀）；国际服（Riot）走 UE4 标准顶层 `Config\WindowsClient\GameUserSettings.ini`。因此 `config::find_ini_files(root, region)` 按 `GameRegion` 分流——区服来自进程路径（自动模式，`process.rs`）或 UI 序号 `0=国服/1=国际服`（手动模式，`main.rs::game_region`）。该约束由 `config.rs` 的 `cn_*` / `intl_*` 测试锁定。
- ini 改写中，`FullscreenMode` 行插入在 `HDRDisplayOutputNits` 之后。
- 设置持久化到 `%APPDATA%/valstretch/settings.json`，默认目标分辨率 1440×1080。
- 资源图标仅 MSVC 目标通过 `embed-resource` 嵌入（gnu 目标跳过，避免破坏交叉 check）。
