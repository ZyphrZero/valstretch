# ValStretch 技术文档

本文档记录开发、构建、发布和实现细节。面向普通用户的说明请看项目根目录的 `README.md`；系统分层与架构图见 [`knowledge_base/02-architecture.md`](knowledge_base/02-architecture.md)；Monitor 自动模式的固定流程与事务合同见 [`knowledge_base/11-monitor-auto-contract.md`](knowledge_base/11-monitor-auto-contract.md)；性能优化即时写入的专题说明见 [`knowledge_base/12-performance-optimization.md`](knowledge_base/12-performance-optimization.md)；自动诊断与报告导出的事件格式、采集范围和排障步骤见 [`knowledge_base/13-diagnostics.md`](knowledge_base/13-diagnostics.md)。

## 项目定位

ValStretch 是一个 Windows 桌面工具，用于把 VALORANT 设置为真实拉伸分辨率（16:9 → 4:3）。它统一采用“禁用 Monitor + NVIDIA/AMD 驱动自定义模式”机制，同时提供：

- **自动视图**：基于进程路径、父进程、Authenticode 签名与活动连接反向 DNS 自动识别区服，执行完整的 Monitor 禁用、引导模式、目标模式切换与退出恢复事务，并提供可选的游戏配置协作检查与修正。
- **手动视图**：独立管理 Monitor 设备状态、驱动自定义分辨率、手动桌面模式切换与全局快捷键。

实现基于 Rust + Slint 软件渲染，核心业务与界面解耦，可在无 GUI 环境下独立测试配置、进程、模式目录、事务恢复与 UI 契约。

## 目录结构

```text
valstretch/
├── Cargo.toml
├── build.rs
├── assets/
│   ├── fonts/
│   ├── i18n/
│   ├── img/
│   ├── logo/
│   ├── pay/
│   └── svg/
├── docs/
│   ├── technical.md
│   ├── knowledge_base/
│   └── knowledge_user/
├── examples/
│   └── render-readme.rs
├── scripts/
│   └── release.cmd
├── ui/
│   ├── app-window.slint
│   ├── components.slint
│   └── theme.slint
└── src/
    ├── lib.rs
    ├── ui_contract_tests.rs
    ├── main.rs
    ├── tray_win.rs
    ├── app/
    │   ├── mod.rs
    │   ├── startup.rs
    │   ├── window.rs
    │   ├── toast.rs
    │   ├── tray.rs
    │   ├── driver_panel.rs
    │   ├── hotkeys.rs
    │   ├── auto_bridge.rs
    │   ├── settings_panel.rs
    │   └── tests.rs
    ├── bin/
    │   └── display-probe.rs
    ├── diagnostics/
    ├── driver_modes.rs
    ├── driver_modes/
    │   ├── types.rs
    │   ├── store.rs
    │   ├── catalog.rs
    │   ├── provisioning.rs
    │   └── tests.rs
    ├── monitor_disable_auto.rs
    ├── monitor_disable_auto/
    │   ├── cfg_sync.rs
    │   ├── observation.rs
    │   ├── source.rs
    │   ├── transaction.rs
    │   └── tests.rs
    ├── monitor_disable_route.rs
    ├── monitor_device.rs
    ├── manual_display_state.rs
    ├── display.rs
    ├── display_target.rs
    ├── custom_resolution.rs
    ├── amd_adl.rs
    ├── amd_adlx.rs
    ├── nvapi.rs
    ├── nvcpl.rs
    ├── scaling.rs
    ├── driver_mode_hotkeys.rs
    ├── config.rs
    ├── process.rs
    ├── performance.rs
    ├── sensitivity.rs
    ├── settings.rs
    ├── i18n.rs
    ├── recovery.rs
    ├── elevation.rs
    ├── autostart.rs
    ├── app_paths.rs
    ├── atomic_file.rs
    └── runtime_log.rs
```

## 核心模块

### 二进制应用层（`valstretch`）

- `src/main.rs`：程序入口，声明 Slint 生成模块与 `app`/`tray_win` 子模块，调用 `app::run()` 并上报启动失败。
- `src/app/mod.rs`：编排应用启动与退出生命周期，持有 `AppRuntime`（自动/手动 Monitor 槽位与托盘句柄，含显式 `shutdown()` 与 `Drop` 兜底清理）、`PendingValueUpdate<T>`、Toast 状态通知和运行日志镜像定时器。
- `src/app/startup.rs`：内部 CLI helper / 看门狗 / 诊断导出参数分发、单实例互斥量与唤醒监听、启动数据隔离恢复、按需 UAC 提权确认，以及启动期自动/手动待恢复事务检查。
- `src/app/window.rs`：Slint `software` 渲染后端与 winit 窗口属性配置、`UiAnimationPreferenceHandler::about_to_wait`、内嵌字体与 CJK 回落链、无边框拖拽与 `WM_NCHITTEST` 边缘缩放、单截图主题交叉淡化，以及目录选择/打开。
- `src/app/toast.rs`：独立 `VS-Toast` 通知窗口生命周期、按实际窗口 DPI 换算与定位、`NOACTIVATE + TOOLWINDOW` 样式和悬停暂停倒计时。
- `src/app/tray.rs` / `src/tray_win.rs`：原生 Win32 托盘图标、右键菜单、全局快捷键消息路由、窗口显隐切换和统一关闭/退出流程。
- `src/app/driver_panel.rs`：驱动模式目录刷新、预设与自定义模式批量创建、拖拽排序、删除、手动模式切换、原桌面恢复，以及 Monitor 设备面板 1200ms 轮询与逐设备启停。
- `src/app/hotkeys.rs`：热键录入弹窗的按键映射、冲突校验、事务性注册与持久化回滚。
- `src/app/auto_bridge.rs`：自动模式开关预检、手动 Monitor 事务衔接、`MonitorDisableAutoEvent` 映射、自动页联合刷新以及区服路径列表刷新。
- `src/app/settings_panel.rs`：启动设置同步与 `current_settings()` 组装、NVIDIA/AMD 缩放读写回调、Windows 性能优化后台回调、目录检测、诊断导出、自启动同步、外链打开与灵敏度换算。
- `src/app/tests.rs`：集中维护 `valstretch` 二进制单元测试。

### 核心库层（`vs`）

- `src/config.rs`：国服/国际服安装目录发现、生效 `GameUserSettings.ini` 定位以及自动模式配置合规检查与永久修复。
- `src/display.rs`：读取当前桌面分辨率、枚举 Windows 可用显示模式、切换和精确恢复完整 `DisplayModeSnapshot`。
- `src/display_target.rs`：只读映射 Windows CCD 显示路径、Monitor PnP 设备、主显示 GDI 名称与 NVIDIA display ID / AMD 显示源。
- `src/process.rs`：检测 VALORANT 进程，验证游戏窗口与客户区稳定，并综合路径、父进程、Authenticode 签名和活动 TCP 连接反向 DNS 判定区服。
- `src/monitor_disable_auto.rs` + `src/monitor_disable_auto/{cfg_sync,observation,source,transaction,tests}.rs`：自动模式状态机、物理显示源绑定、可选 cfg 协作与退出重申、Active 期每秒只读观测、schema 2 journal 事务与崩溃 watchdog。
- `src/monitor_disable_route.rs`：手动禁用/启用 present Monitor devnode，持久化恢复目标并通过正常退出、`Drop` 与独立 watchdog 尽力恢复。
- `src/monitor_device.rs`：SetupAPI / cfgmgr32 Monitor PnP 设备枚举、禁用与启用（绝不操作 Display Adapter）。
- `src/driver_modes.rs` + `src/driver_modes/{types,store,catalog,provisioning,tests}.rs`：统一的驱动模式目录抽象、稳定 ID、所有权 registry 与排序持久化、批量创建补偿回滚与删除策略。
- `src/custom_resolution.rs` / `src/nvapi.rs` / `src/nvcpl.rs`：NVIDIA custom display 枚举、CT / NVAPI 创建发布与删除；`nvcpl.dll` 唯一定位、加载与按根因分类报错。
- `src/amd_adl.rs` / `src/amd_adlx.rs`：AMD ADL2 timing override 管理与 ADLX 缩放设置接口。
- `src/scaling.rs`：通过 `nvcpl.dll`（NVIDIA）与 `amd_adlx`（AMD）为高级设置提供主显示器缩放配置读写。
- `src/driver_mode_hotkeys.rs`：驱动模式全局快捷键校验与 schema v2 持久化。
- `src/manual_display_state.rs`：保存首次手动切换前的完整桌面快照，仅在用户显式恢复时还原。
- `src/performance.rs`：即时查询与调整 Windows 游戏模式、控制器启动 Game Bar、后台录制和活动电源计划。
- `src/sensitivity.rs`：`16:9 → 4:3` 参考换算与同 DPI、同 `cm/360` 口径的 CS2 / VALORANT 双向灵敏度换算。
- `src/app_paths.rs` / `src/atomic_file.rs` / `src/recovery.rs`：`%APPDATA%\valstretch` 路径约束、原子文件替换与隔离，以及事务 journal / watchdog 基础设施。
- `src/autostart.rs`：Windows 登录计划任务管理，按当前进程权限选择 `LeastPrivilege` 或 `HighestAvailable`，创建后回读确认，并在同步时清理旧版 `HKCU\...\Run\ValStretch` 注册表启动项。
- `src/elevation.rs`：按需 UAC 提权确认与 `runas` 管理员重启。
- `src/settings.rs`：`settings.json` 容错加载、旧版遗留字段安全规范化（旧 `resolution_route: 0` 关闭 `auto_mode`、旧单一 `config_root` 迁入空区服槽）、版本检查、合法性校验与原子保存。
- `src/i18n.rs`：7 语言编译期静态表查询与参数插值。
- `src/runtime_log.rs` / `src/diagnostics/`：统一日志分发（终端、8MB×3 轮转文件、UI 镜像）与结构化诊断报告导出。
- `src/ui_contract_tests.rs`：以源码契约锁定关键 UI 与桥接不变量。

### Tips 顶层浮层

`ui/components.slint::Tips` 只绘制问号触发器，并在悬浮时通过 `absolute-position` 把窗口坐标、标题、正文和卡片尺寸发布到 `TipsOverlayState`。`ui/app-window.slint::AppWindow` 在所有页面和 `Dialog` 之后只声明一个 `TipsOverlay` 作为唯一绘制面。禁止复制提示卡、添加页面级局部 `z` 修补、改用原生 `PopupWindow` 或监听 `absolute-position` 的 `changed` 事件。

Slint 的 `pure callback translate` handler 在 `AppWindow::new()` 返回后由 Rust 安装，因此 `t()` / `ta()` 依赖初始为 `false` 的 `translations-ready` 屏障；`src/app/mod.rs` 安装 `on_translate` 后立即设为 `true` 触发全部翻译重新求值。

### 灵敏度换算

`src/sensitivity.rs` 固定 UI 索引为 `0=16:9 -> 4:3`、`1=CS2 -> VALORANT`、`2=VALORANT -> CS2`。宽高比换算系数为 `0.75`，CS2/VALORANT 双向换算按同 DPI、同 `cm/360` 使用 `0.022 / 0.07` 及其倒数。内部使用 `f64` 精确计算，输出最多保留三位小数并去除末尾零；UI 中的简写系数仅作展示说明。

### 驱动模式列表滚动

模式行在 `ScrollView` 内绝对定位，必须显式设置 `content-width`、按行数计算的 `content-height` 和同高内容容器。排序手柄禁用 `ScrollView` 拖拽平移，将局部鼠标坐标转换为滚动内容坐标，并用 16ms Timer 在上下边缘自动滚动。

### 明暗主题过渡

主题切换截取一次旧窗口 RGBA 快照（Slint `1.17.1+` 保留无边框四角 alpha），立即应用新主题，随后 Rust 每 `8ms` 推进进度在 `160ms` 内用 smoothstep 淡出旧截图，结束后释放快照。定时器不得逐帧重新生成 `Image`，也不得用 `make_opaque()` 覆盖 alpha。

### 主窗口无边框与 Win10/Win11 兼容

主窗口永久无边框：Slint 固定 `no-frame: true`，winit 固定 `with_decorations(false)` 和 `with_resizable(true)`。禁止调用 `Window::set_decorations()`、`SetWindowRgn`、DWM 圆角或手工改写 `WS_*`。

`src/app/window.rs::install_window_resize` 通过 WndProc 子类在窗口边缘约 6 逻辑像素内返回 `HT*` 命中码支持自由拖拽缩放，并在 `WM_EXITSIZEMOVE` 时经事件循环回写 `window_width` / `window_height` 并保存设置。页面切换时以用户记忆高度为下限（`max(页面所需高度, window-height)`），保留当前宽度。自绘关闭按钮和系统 `CloseRequested` 均走 `app/tray.rs::request_close()`。

### Windows 性能优化

`src/performance.rs` 管理四项 Windows 用户设置（游戏模式、关闭控制器启动 Game Bar、关闭后台录制、高性能电源计划）。所有操作均为后台线程执行的即时写入 + 精确回读，不保存原值快照、不创建快照文件、不提供恢复原始值入口；部分写入或复检失败时不回滚已成功写入的项目。详见 [`knowledge_base/12-performance-optimization.md`](knowledge_base/12-performance-optimization.md)。

## 配置处理与区服判定

国服安装目录自动发现支持 `Tencent Games\VALORANT\live`、WeGame `WeGameApps\rail_apps` 布局，以及独立目录名 `无畏契约`、`无畏契约(2001715)`、`VALORANT(2001715)` 下的 `live`。不带应用 ID 后缀的 `VALORANT\live` 必须位于 `Tencent Games` 或 `WeGameApps\rail_apps` 下，避免与国际服歧义。

国服与国际服实际生效的 `GameUserSettings.ini` 位置不同：

- **国服**：读取账户快照 `Config\<LastKnownUser*>\WindowsClient\GameUserSettings.ini`（`<LastKnownUser>` 来自 `Config\WindowsClient\RiotLocalMachine.ini` 的 `[UserInfo]` 节）；自动模式配置协作在账户快照存在时还会同步维护已存在的顶层 `Config\WindowsClient\GameUserSettings.ini`。
- **国际服**：读取顶层 `Config\WindowsClient\GameUserSettings.ini`，不修改账户快照目录中的文件。

### 自动模式的配置协作边界

用户可关闭自动页的「允许修改 cfg」跳过全部 INI 检查与写入。开启时，仅在识别出区服并定位到生效文件后，于 `[/Script/ShooterGame.ShooterGameUserSettings]` 节中维护三个键（「全屏」与「全屏窗口（无边框）」搭配「填充」均支持拉伸，默认为全屏窗口 + 填充）：

```ini
bShouldLetterbox=False
bLastConfirmedShouldLetterbox=False
FullscreenMode=1
```

选择「全屏」时 `FullscreenMode=0`；选择「不填充」时两个 Letterbox 键为 `True`。同时若 `[/Script/Engine.GameUserSettings]` 中存在历史遗留或外部写入的同名冲突键（`bShouldLetterbox`、`bLastConfirmedShouldLetterbox`、`FullscreenMode`），修复时会自动清除。分辨率、窗口位置、画质等级、`LastConfirmedFullscreenMode`、`PreferredFullscreenMode` 等其他字段一律不改动。写入前检查文件及目录只读属性；多文件修复先把全部原文保存在内存中，任一原子写入失败时逆序回写已修改文件并聚合错误。配置修复不创建独立备份文件，也不阻塞显示事务。

## 自动模式流程

自动模式由 `src/monitor_disable_auto/` 管理，不要求用户手动选择区服：

```text
等待游戏进程并综合识别区服（路径 / 父进程 / Authenticode 签名 / 活动 TCP 反向 DNS）
  -> 允许改 cfg 且区服明确时尽力检查并修复生效配置（失败只告警，不阻断）
  -> 复检 1280x882 引导模式与所选稳定目标 mode_id
  -> 保存完整原始 DisplayModeSnapshot，校验全部 present Monitor 为 started 且可禁用
  -> 持久化 schema 2 journal 并完成独立 watchdog 握手
  -> 等待游戏窗口可见且客户区稳定（上限 60s）
  -> 禁用全部目标 Monitor
  -> 精确应用并验证 1280x882 引导模式
  -> 等待游戏窗口稳定采用 1280x882（上限 15s），尝试 DwmFlush 并复查桌面模式
  -> 等待用户设定的引导停留时间（默认 3000ms，可随时响应中止）
  -> 精确应用并验证所选目标 4:3 模式
  -> Active 阶段每秒只读观测桌面模式、游戏窗口客户区与前台 PID，等待同一 PID 退出
  -> 逆序启用 Monitor，并按物理显示源身份恢复完整原始桌面快照
  -> 确认退出且无其他游戏 PID 时按选项可选重申 cfg
```

`monitor-disable-auto-transaction.json` 使用严格 schema 2：`display_source` 保存物理接口路径与实例 ID，`monitors` 为不可变初始快照。预检、每局重检与恢复均按物理身份唯一重新解析 GDI 名称，不受禁用/启用后 Windows 重排 `\\.\DISPLAYn` 影响，也不依赖 `custom-mode-registry.json`。旧 schema 1 记录不猜测补齐，原样保留并引导处理。

## 手动模式与驱动自定义模式

手动视图将四个状态域完全隔离：

1. **Monitor 设备状态**：批量禁用前记录全部 present Monitor 并仅停用原先 `started` 的设备；手动逐设备切换会同步更新手动事务恢复目标。正常退出、`Drop` 和 watchdog 均尽力恢复本次禁用的设备。
2. **驱动自定义模式**：支持批量创建 `1440×1080`、`1280×960`、`1920×1440` 预设与自定义宽高/刷新率（`1..=1000Hz`），批内任一失败逆序回滚本批已创建项。若 Windows 已存在同参数模式，则验证精确 `DEVMODEW` 后登记为复用项，不重复写入驱动。模式列表支持拖拽排序，“使用中”模式禁用应用与删除按钮，删除外部模式需二次确认。
3. **手动桌面模式**：首次手动切换前保存完整原始快照到 `manual-display-state.json`，后续切换不覆盖；仅由用户显式点击“恢复原始分辨率”还原并清理。存在手动 Monitor journal 时，仅允许本进程持有的 `Active` 事务与之共存。
4. **全局快捷键**：仅在手动视图且自动模式关闭时注册。支持逻辑字母 `A-Z`、主键盘数字、`F1-F24`、常用 OEM 标点与修饰键组合，经托盘窗口 `MOD_NOREPEAT` 注册；录入时临时注销，新集合全部注册成功才持久化，否则回滚旧注册。

### NVIDIA / AMD 驱动集成要点

- **NVIDIA 自定义分辨率**：始终通过公开 NVAPI 枚举驱动 catalog。创建时优先通过 `nvcpl.dll` CT（`NvCplApiCTCalc` AUTO timing + `NvCplApiCTTest` + Windows unsupported-resolution cache 发布）；`CtCalcRejected` 通过类型化错误映射七语言引导。无完整 CT 能力时回退到公开 NVAPI（`GetTiming` / `TryCustomDisplay` / `SaveCustomDisplay`），若 Windows 暂未发布则保留驱动项并引导在 NVIDIA 控制面板测试保存。
- **`nvcpl.dll` 加载**：缩放与 CT 共用 `src/nvcpl.rs::NvCplLibrary::load_first_usable()`，按固定顺序探测 NVIDIA App → NVIDIA 控制面板 → 驱动注册表登记路径 → `System32`，保留每个候选的失败细节并按真实根因分类引导。
- **AMD 自定义分辨率**：使用 ADL2（`ADL2_Display_ModeTimingOverrideX3_Get` → `ADL2_Display_ModeTimingOverrideX2_Set`），完成后重建 context 重新枚举验证持久化。
- **显卡缩放设置**：高级设置中的 NVIDIA（`0x66` 模式/设备、`0x67` 覆盖）与 AMD（ADLX 模式、GPU 缩放、整倍缩放、HDCP）均直接与驱动同步，写入失败回滚控件；拉伸与模式切换流程均不自动改写缩放设置。

## 构建、测试与发布

Windows MSVC 工具链：

```powershell
cargo build --release --bin valstretch        # 日常优化构建 → target\release\valstretch.exe
cargo build --profile dist --bin valstretch   # 发布构建（fat LTO）→ target\dist\valstretch.exe
cargo run --locked --example render-readme    # 重新生成 README 界面截图
```

提交前质量门禁（与 `.github/workflows/release.yml` 一致）：

```powershell
cargo fmt --all -- --check
cargo test --locked --no-default-features --lib
cargo test --locked --bin valstretch -- --test-threads=1
cargo clippy --locked --all-targets -- -D warnings
git diff --check
```

发布脚本位于 `scripts\release.cmd`，产出 `dist\valstretch-<version>-windows-x64.zip`（仅含 `valstretch.exe`）与 `dist\SHA256SUMS.txt`。详见 [`knowledge_base/08-build-test-release.md`](knowledge_base/08-build-test-release.md)。

## 持久化数据文件

所有持久化文件统一位于 `%APPDATA%\valstretch\`，均采用同目录临时文件 + `sync_all` + 写穿透原子替换：

```text
%APPDATA%\valstretch\settings.json
%APPDATA%\valstretch\monitor-disable-auto-transaction.json
%APPDATA%\valstretch\monitor-disable-transaction.json
%APPDATA%\valstretch\custom-mode-registry.json
%APPDATA%\valstretch\driver-mode-order.json
%APPDATA%\valstretch\driver-mode-hotkeys.json
%APPDATA%\valstretch\manual-display-state.json
%APPDATA%\valstretch\valstretch.log
```

- `settings.json`（schema `1`）：`#[serde(default)]` 容错缺失/未知字段，加载时对旧版遗留 `resolution_route: 0` 自动置 `auto_mode = false`、对旧版单 `config_root` 自动迁入当前所选空区服槽，`validate()` 校验值域，保存 `config_root_cn/intl`、`monitor_auto_*`、主题/语言/通知/窗口尺寸及显卡缩放最后已知值。损坏或校验失败时经用户确认隔离为 `.invalid-*` 后重建默认文件。
- `ui_animations` 通过 `src/app/window.rs::apply_ui_animation_preference()` 与 `UiAnimationPreferenceHandler::about_to_wait` 覆盖 Slint 1.19 在焦点变化时按系统「动画效果」写入的 `MotionPreference`。
- 开机自启动由 `src/autostart.rs` 管理，使用 Windows 登录计划任务（`ValStretch` / `ValStretch (Admin)`），普通进程创建 `LeastPrivilege`，管理员进程创建 `HighestAvailable`，静默启动传 `/silent`，位于临时目录时拒绝启用。
- 各状态文件的精确字段与删除条件详见 [`knowledge_base/05-data-and-configuration.md`](knowledge_base/05-data-and-configuration.md)。
