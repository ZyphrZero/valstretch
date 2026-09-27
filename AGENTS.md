
## 技术文档索引

详细的开发、构建、发布与实现细节放在 `docs/`（本文件只收录开发约束与关键坑，展开内容查那里）：

- [`docs/technical.md`](docs/technical.md) — 完整技术文档，涵盖：项目定位 / 目录结构 / 核心模块职责（`config`·`display`·`process`·`monitor`·`scaling`·`performance`·`settings`·`i18n`·`main`·`tray_win`）/ 配置处理（`.valbak` 备份与幂等改写）/ 自动模式监控流程 / NVIDIA 缩放模式覆盖 / Windows 性能优化即时写入 / 日常 `release` 与最终 `dist` 构建 / 跨平台 `cargo check` / 发布脚本 `scripts\release.cmd`（含 `-Pack` / `-Jobs`）/ VMProtect 发布注意事项 / `%APPDATA%\valstretch\settings.json` 设置文件。
- 根目录 `README.md` 面向普通用户，与上述文档分工不同：改用户向文案看 README，改实现细节看 `docs/`。

## 项目规则（最高优先级）

- 禁止使用 GPU 渲染路径。
- 禁止编写兼容性或 fallback 代码。
- Git 提交信息必须直接以 Conventional Commit 标题开头；禁止在标题前添加 `@`，也禁止使用独立的 `@` 行包裹提交信息。
- **错误提示必须具有用户引导性**：所有面向用户展示的错误，在保留准确失败原因、相关对象（如文件路径、区服、显示器或驱动）和必要技术细节的同时，必须明确说明用户下一步应如何处理以及处理后如何重试；不得只展示底层错误、错误码或“操作失败”。引导步骤必须与已确认的根因一致，不得通过静默 fallback、伪造成功或未经验证的操作掩盖失败；同一根因在预检、执行、日志和 Toast 等不同出口应复用一致的引导文案。无法由用户自行恢复时，也必须明确说明限制和需要的外部条件，不能给出虚假的解决步骤。

### i18n

- 开发时仅更新 `assets/i18n/zh-CN.toml`（中文）语言文件，除非用户明确指定需要更新全部的 i18n，这是为了开发期间加快主功能开发速度，减少非必要的 Token 消耗。
- **关键约束**：`build.rs` 的 `verify_translations()` 会在编译期校验 `zh-CN.toml`、`en.toml`、`zh-TW.toml`、`zh-HK.toml`、`ja.toml`、`ko.toml` 与 `ru.toml` 的 **key 集合完全一致**（多/少一个 key 都会让 `cargo build` / `cargo test` panic）。因此「仅更新 zh-CN」针对的是**改文案（值）**；**新增 key 时必须同时在全部语言文件加同一 key**，否则构建失败。
- i18n 由 `src/i18n.rs` 实现：`build.rs` 在编译期解析七个 toml、校验 key 集合，并生成按 dotted-path 排序的静态 `&[(&str, &str)]` 表；运行时二分查找，不再解析 TOML 或构建 `HashMap`。查找走 `i18n::t(lang, "a.b.c")`，带插值的走 `tr(lang, key, &["v1","v2"])`（`{0}`/`{1}` 占位）。缺 key 会直接 panic，不会静默回退；测试还会校验各语言占位符集合与中文基准一致。

## 构建与运行

仅 Windows 是真正的目标平台（VALORANT 仅运行于 Windows）。

```cmd
cargo run                                  # debug 运行（Windows，需 MSVC 工具链）
cargo build --release                      # 日常优化构建 → target/release/valstretch.exe
cargo build --profile dist                 # 最终分发构建 → target/dist/valstretch.exe
cargo build --release --bin valstretch     # 仅构建日常优化版正式主程序
cargo build --profile dist --bin valstretch # 仅构建最终分发版正式主程序
cargo test --no-default-features --lib     # 核心逻辑单测，跨平台，无 GUI/系统库依赖
cargo check --target x86_64-pc-windows-gnu # Linux/WSL 类型检查（需先 rustup target add）
```

- 本 package 除 `valstretch` 外还有 Cargo 自动从 `src/bin/*.rs` 发现的 `display-probe` 二进制 target。未指定 `--bin` 的 `cargo build` 会构建所有适用的二进制，因此会在对应的 `target/<profile>/` 下同时生成 `display-probe.exe`；`default-run = "valstretch"` 只决定裸 `cargo run` 启动哪个程序，不限制 `cargo build`。`display-probe.exe` 是只读的显示身份诊断工具，以 JSON 输出活动显示路径、Monitor PnP 与 NVIDIA 映射，不会修改系统，也不是主程序的运行时依赖。只需正式主程序时必须显式使用 `--bin valstretch`。
- `[profile.release]` 为日常验证优化：关闭 LTO、8 个 codegen unit、开启增量编译；`[profile.dist]` 才是发布配置：fat LTO、单 codegen unit、关闭增量编译。需降低编译并行压力时给 Cargo 加 `--jobs 1`。
- `scripts\release.cmd` 始终构建 `dist` profile，并从 `target\dist` 打包；构建阶段未指定 `--bin`，所以会顺带构建上述辅助工具，但发布包只收录 `valstretch.exe`。`-Jobs N` 同时传给测试和构建，`0` / 省略表示 Cargo 默认并行度。`-Pack` 期待 `target\dist\valstretch.vmp.exe`。CMD 入口检查 Cargo、ZIP 和 SHA-256 工具的退出码，不得失败后继续打包旧 exe。
- 在 Linux/WSL 上直接 `cargo build`（带 GUI）会因 `fontconfig`（slint 依赖）失败。用 `--no-default-features --lib` 或交叉 `check` 绕过；`RUST_FONTCONFIG_DLOPEN=1` 对当前 slint 版本无效，不要用它。
- `cargo test --no-default-features --lib` 覆盖 `config.rs` 的 ini/区服定位/国服目录搜索、`process.rs` 的区服判定、`monitor.rs` 的选路与恢复、`settings.rs` 的严格 schema/校验/原子保存、`i18n.rs` 的 key 对齐/插值。

## 架构

- **两个 crate**：lib crate 名为 `vs`（不是 `valstretch`），由 `src/lib.rs` 重新导出全部模块；bin crate 名为 `valstretch`，需要 feature `gui`（默认启用）。
- **UI 真相来源是 `.slint` 文件**：`build.rs` 用 `slint_build::compile("ui/app-window.slint")` 编译；`app-window.slint`（~91KB，主界面）/ `components.slint`（~40KB，共享组件）/ `theme.slint`（~5KB，主题常量）。改 UI 即改这些文件。
- **逻辑/UI 解耦**：`src/lib.rs` 下 config / display / monitor / process / scaling / settings / i18n 全部与界面无关，可在任意平台编译测试。`src/main.rs`（~81KB）是 Slint↔logic 桥接层：显式初始化 winit 软件后端、UI 回调、Win32 toast 窗口、主窗口无边框控制、字体注册、托盘图标、原生文件夹选择对话框（rfd）。
- **核心流程**：定位 `GameUserSettings.ini` → 备份（`.valbak`）→ 改写为拉伸配置（`ResolutionSize*`、`WindowPos*`、`bShouldLetterbox`、`FullscreenMode=2` 等，**幂等且保留 CRLF**）→ 切换桌面分辨率（`ChangeDisplaySettingsEx`）→ 尝试将 NVIDIA 缩放设为“全屏幕 + GPU”。自动模式下 `monitor.rs` 后台轮询 `VALORANT-Win64-Shipping.exe`，启动即应用、退出即恢复 ini 与桌面分辨率。
- **`src/scaling.rs`**：两组 NVIDIA 驱动 FFI。`LoadLibraryA("nvapi64.dll")` 的 NVAPI display-config 路径负责所有显示目标的 GPU 全屏缩放；控制面板 API（`nvcpl.dll`，加载见 `src/nvcpl.rs`）路径负责主 GPU/主显示器的“全屏幕 + GPU”与缩放模式覆盖。仅限 NVIDIA，所有错误非致命（记录日志/回滚 UI，不中断主流程）。
- **`src/nvcpl.rs`**：`nvcpl.dll` 的唯一定位/加载/符号绑定入口，被 `scaling.rs` 与 `custom_resolution.rs` 共用。`nvcpl.dll` **不是 NVIDIA App 独有组件**，按固定顺序探测四处：`NVIDIA App\NvCpl` → `Control Panel Client`（传统 NVIDIA 控制面板）→ `HKLM\SOFTWARE\NVIDIA Corporation\Global\NvCplApi\Path` → `%SystemRoot%\System32`；重复路径只探测一次。因此只装了驱动 + 控制面板、没有 NVIDIA App 的机器同样可用，不得把缺失原因一律归结为“未安装 NVIDIA App”。每个候选的存在性与加载错误都要保留，全部失败时合并上报所有候选路径；仅当全部候选都属于“文件不存在 / `0x8007007E` / `0x80070485`”才给安装引导，其他错误（如 `0x80070005`）走修复驱动 + 安全软件引导。符号缺失的错误必须点明实际加载来源与路径，指向“更新驱动/控制面板组件”，而不是让用户去装别的软件。
- **`src/performance.rs`**：性能优化页只管理 Windows 游戏模式、控制器启动 Game Bar、Game DVR / 后台捕获和高性能电源计划。每个 UI 开关都直接代表对应 Windows 功能的目标状态，拨动后在后台立即写入并精确回读验证；不保存或恢复原始设置，不创建 `performance-optimization.json`。游戏模式关闭写入两个 `0`，控制器 Game Bar 和后台录制关闭优化时写入 `1`，高性能开关关闭时切换到内置平衡计划。部分写入失败时不回滚已成功写入的项目，需刷新确认实际状态，处理根因后再次拨动对应开关重试。查询/应用必须在后台线程执行。

## 关键约束与坑

- Slint 精确锁定为 `1.17.1`，并只启用 `renderer-software` + `backend-winit`（对应顶部「禁止 GPU 渲染」）；`1.17.1` 修复了透明窗口 `take_snapshot()` 把整张 RGBA 快照输出为 alpha=0 的问题，明暗主题交叉淡化与无边框透明圆角都依赖该修复，禁止降级或重新用 `make_opaque()` 覆盖整张截图 alpha。改 Slint feature 时不要启用任何 GPU renderer。Windows 上的 `i-slint-backend-winit` / `winit` 直接依赖是有意的：`main.rs` 需要用 backend builder 的 window-attributes hook 在 toast HWND 创建时设置 `with_active(false)` + `with_skip_taskbar(true)`，不要当作可删的重复依赖。
- 托盘由 `src/tray_win.rs` 原生 Win32 自实现（专用线程 + message-only 窗口 + `Shell_NotifyIconW` + `CreatePopupMenu`），**不依赖 `tray-icon` crate**。`NOTIFYICONDATAW.cbSize` 必须显式设为 `sizeof`（上游 tray-icon 至今用 `..mem::zeroed()` 致 cbSize=0，图标加不上——这正是当初本地 vendor 那份补丁的内容，现已内化）。改托盘行为看 `src/tray_win.rs`。
- 字体注册用 `slint::fontique_010::shared_collection()`（Slint 1.17.1），对应 `unstable-fontique-010` feature；旧 `register_font_from_memory` 已移除。
- 主窗口永久使用无边框模式，不提供 Windows 原生标题栏或运行期装饰切换。Slint 必须固定 `no-frame: true`，winit 创建 `ValStretch` HWND 时必须固定 `WindowAttributes::with_decorations(false)`；设置模型、翻译和高级设置中不得重新加入窗口模式开关，也不得调用 `Window::set_decorations`、`SetWindowRgn`、DWM 圆角或手动改写 `WS_*`。窗口外观由 Slint 透明 Window 底、`Theme.radius-window` 客户区和最上层 1px 圆角描边绘制四个圆角；工具栏单独绘制顶部圆角帽，与客户区使用相同的 `Theme.background` 且不绘制底部分隔线，不能形成独立灰色标题带，也不得依赖 software renderer 的 `clip` 裁切整窗内容。应用内顶部栏始终提供空白拖动区、最小化和关闭；自绘关闭与系统 `CloseRequested` 必须复用 `request_close()`，保留关闭到托盘和退出恢复语义。`raw-window-handle` 仅用于主窗口图标等需要 HWND 的操作；toast 窗口按固定标题 `"VS-Toast"` 用 `FindWindowW` 轮询 HWND（最长 2 秒）。Toast 必须在 HWND 就绪后用 `GetDpiForWindow` 计算物理像素尺寸/边距，并保持 `NOACTIVATE + TOOLWINDOW - APPWINDOW`；不要改回首次 `show()` 前的 Slint `scale_factor()`，否则 125% 等 DPI 下会裁切且可能闪现任务栏按钮。
- `components.slint::Tips` 故意把提示卡绘制在同一 Slint 窗口内，避免原生 `PopupWindow` 抢走问号图标的 hover 状态，**所有 Tips / tooltip 浮层必须始终处于同窗口最顶层，禁止被任何兄弟组件覆盖**。不得换回原生 popup。
- Tips 使用点必须根据实际布局传递 `popup-x`、`popup-width` 和必要的 `popup-height`：`popup-x` 应以触发器的绝对位置计算，`popup-width` 应覆盖可读正文所需的设置行或统一容器宽度；固定高度必须按标题和正文的实际行数收紧，禁止用过大的高度制造标题与正文之间的空白。长文本必须通过换行和足够宽度完整显示，不能依赖截断掩盖说明。
- 提示图标必须紧邻它说明的标签或控件。标签文本使用 `horizontal-stretch` 时，必须确认不会把 Tips 推到列末或两个控件之间；需要占满剩余空间时，应让标签和 Tips 先按内容宽度排列，再用独立的弹性空白项填充剩余空间。
- `z` 只在当前父级内生效：新增使用点必须把浮层所在项的最高公共祖先提升到所有可能重叠的兄弟项之上；重复列表中仅提高按钮内部的 `z` 无效，必须在 hover 时提高整行 `z`，或把浮层绘制到列表级统一 overlay。所有新增或调整的 Tips 都要补充 UI 契约测试，锁定触发器位置、坐标传递、尺寸和层级关系。
- 国服自动检测**不再**读 NTFS MFT/USN：`config.rs` 对所有固定盘/可移动盘根目录并发广度优先扫描，在根目录五层范围内匹配官方布局 `Tencent Games\VALORANT\live`，或 WeGame 布局 `WeGameApps\rail_apps\无畏契约(2001715)\live`、`WeGameApps\rail_apps\VALORANT(2001715)\live`、`WeGameApps\rail_apps\VALORANT\live`；与进程区服判定对齐，目录名为 `无畏契约`、`无畏契约(2001715)`、`VALORANT(2001715)` 的 `\live` 不依赖固定父级（网吧管理系统会把游戏目录重排到自有分类目录下，如 `D:\网络游戏\无畏契约\live`）；**不带 ID 后缀的 `VALORANT\live` 与国际服官方布局歧义，仍必须挂在 `Tencent Games` 或 `WeGameApps\rail_apps` 父链之下**。任一磁盘命中即停止其他线程。必须跳过符号链接和 Windows reparse point，避免循环/跨挂载扩张；搜索深度与 2 秒性能预算由 `config.rs` 测试锁定。
- 自动模式的进程区服判定支持官方布局 `Tencent Games\VALORANT\live`，以及 WeGame 相对渠道布局 `WeGameApps\VALORANT\live`、`WeGameApps\rail_apps\VALORANT\live`；带已确认应用 ID 的 `无畏契约(2001715)\live`、`VALORANT(2001715)\live` 不依赖固定父目录。用户自定义的更上层安装前缀不得参与判断；未知布局必须明确报错，不得默认当作国服。
- **生效的 `GameUserSettings.ini` 按区服相反**（实测，勿改回单一目标）：国服（Tencent）走账户快照 `Config\<GUID>\WindowsClient\GameUserSettings.ini`，`<GUID>` 由 `WindowsClient/RiotLocalMachine.ini` 的 `LastKnownUser` 前缀匹配（覆盖 `-ap`/`-alpha1` 等后缀）；国际服（Riot）走 UE4 标准顶层 `Config\WindowsClient\GameUserSettings.ini`。因此 `config::find_ini_files(root, region)` 按 `GameRegion` 分流——区服来自进程路径（自动模式，`process.rs`）或 UI 序号 `0=国服/1=国际服`（手动模式，`main.rs::game_region`）。该约束由 `config.rs` 的 `cn_*` / `intl_*` 测试锁定。
- 自动模式恢复必须做“尽力完成”：任一 ini 恢复失败时仍继续恢复其他 ini，并且**始终尝试恢复桌面分辨率**，最后合并上报所有错误。`monitor.rs::resolution_restore_is_attempted_when_config_restore_fails` 锁定此行为。
- NVIDIA 的 advanced scaling（setting `0x66`：“全屏幕 + GPU”）与 override（setting `0x67`：“覆盖由游戏和程序设置的缩放模式”）是独立状态。手动/自动应用拉伸时会设置 `0x66`，**不会改 `0x67`**；`0x67` 只由高级设置开关直接读写，游戏启动/退出、关闭自动模式、ValStretch 退出都不自动切换它。启动和进入高级设置时以驱动读取值同步 UI；写入失败必须回滚 UI。`nvcpl.dll` 必须经 `src/nvcpl.rs::NvCplLibrary::load()` 以 `LoadLibraryExW(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)` 加载（禁止再硬编码单一路径或绕过该加载器），地址固定为 `gpu_index=0/display_index=0`，写入后必须执行 commit。
- ini 改写中，`FullscreenMode` 行插入在 `HDRDisplayOutputNits` 之后。
- `custom-mode-registry.json` 的显示源归属**禁止只用 GDI 显示编号匹配**：Monitor 自动路线每局游戏禁用再启用显示器后 Windows 会重新分配 `\\.\DISPLAYn` 编号（实测 DISPLAY29 → DISPLAY1），只按 GDI 名匹配会让已登记模式在下次启动后从列表消失并清空自动目标。`driver_modes::RegistryTarget::same_display_source` 必须在双方 `monitor_device_path` 非空时按该物理设备路径匹配，任一侧为空（禁用期间 Windows 会清空它）才回退 GDI 名；由 `driver_modes.rs` 的 `gdi_renumbering_*` / `registered_existing_mode_survives_monitor_renumbering_restart` 测试锁定。
- `monitor-disable-auto-transaction.json` 的桌面模式恢复**禁止直接用 journal 里冻结的 `\\.\DISPLAYn` 编号**：本路线自身的禁用/启用循环、显卡驱动升级（未重启）或显示连接变化都会重新分配 GDI 编号，失效编号会让 `EnumDisplaySettingsW` 返回 FALSE，恢复永久失败且误导性报“显示器未连接”。恢复前必须经 `display_target::resolve_saved_display_source` 把保存身份重新解析到当前 GDI 设备名：优先 `ResolvedDriverMode.monitor_device_path`（随 journal 持久化，`#[serde(default)]` 允许旧记录为空）；Monitor 快照只有一台显示器时按 Monitor instance ID 识别同一物理显示器（覆盖 Windows 清空路径与旧记录缺路径）；只有从未记录路径的旧事务才按原编号匹配，记录过路径的不得回退编号匹配（旧编号可能已指向其他显示器）。每层只接受唯一命中；全部未命中按“显示编号已重新分配”给出重连/重启/删除记录引导。由 `display_target.rs` 的 `resolve_saved_display_source` 相关测试与 `monitor_disable_auto.rs` 的 `display_restore_*` / `unresolvable_display_source_*` 测试锁定。
- 设置持久化到 `%APPDATA%/valstretch/settings.json`，默认目标分辨率 1440×1080。`0.5.x` 使用显式 `schema_version = 1` 的完整严格 schema：旧 schema、缺失字段、未知字段和非法值全部拒绝，不补齐、不迁移、不兼容改写；用户确认后只允许把无效文件隔离为 `.invalid-*` 诊断副本并创建全新默认文件。`scaling_override` 是最后已知的 NVIDIA 驱动覆盖状态，默认 `false`：启动读驱动成功时驱动值覆盖并回写设置，读取失败时才显示保存值。新增设置字段要同步 `Settings`、`Default`、`validate`、UI 属性、`current_settings()` 与严格加载测试。
- 性能优化是即时写入模块：不得保存或恢复原始设置快照，不得创建 `performance-optimization.json`，也不得在启动/退出时静默应用。用户拨动开关后只写入该项目的目标值并精确回读验证；其他项目保持当前系统状态。写入或复检失败时不得回滚已成功写入的项目，必须刷新并显示实际状态，指导用户处理根因后再次拨动对应开关重试。性能页不提供应用按钮、恢复入口或快照状态；页面外层只允许一个页面卡片，优化项使用无框分隔行，禁止 card-in-card。
- 资源图标仅 MSVC 目标通过 `embed-resource` 嵌入（gnu 目标跳过，避免破坏交叉 check）。
