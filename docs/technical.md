# ValStretch 技术文档

本文档记录开发、构建、发布和实现细节。面向普通用户的说明请看项目根目录的 `README.md`；Monitor 自动模式的固定流程、事务合同与待完成实机验收见 [`knowledge_base/11-monitor-auto-contract.md`](knowledge_base/11-monitor-auto-contract.md)，性能优化即时写入的专题说明见 [`knowledge_base/12-performance-optimization.md`](knowledge_base/12-performance-optimization.md)。

## 项目定位

自动诊断与报告导出的事件格式、采集范围和排障步骤见 [`knowledge_base/13-diagnostics.md`](knowledge_base/13-diagnostics.md)。

ValStretch 是一个 Windows 小工具，用于把 VALORANT 设置为真实拉伸分辨率。原有路线可在游戏启动 / 退出时自动切换桌面分辨率与游戏配置；禁用 Monitor 路线同时提供手动设备/驱动模式管理，以及由进程证据自动识别区服、配置协作为可选提示的独立自动 Monitor/显示事务。

当前实现使用 Rust + Slint。核心逻辑和界面解耦，便于单独测试配置处理、进程检测、分辨率切换和设置持久化。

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
│   │   ├── README.md
│   │   ├── 11-monitor-auto-contract.md
│   │   └── 12-performance-optimization.md
│   └── knowledge_user/
│       ├── README.md
│       └── 11-performance-optimization.md
├── scripts/
│   └── release.cmd
├── ui/
│   └── app-window.slint
└── src/
    ├── lib.rs
    ├── main.rs
    ├── app_controller.rs
    ├── app_runtime.rs
    ├── slint_adapter.rs
    ├── app_paths.rs
    ├── atomic_file.rs
    ├── autostart.rs
    ├── elevation.rs
    ├── bin/
    │   └── display-probe.rs
    ├── config.rs
    ├── display.rs
    ├── display_target.rs
    ├── process.rs
    ├── monitor.rs
    ├── legacy_route_recovery.rs
    ├── recovery.rs
    ├── monitor_disable_auto.rs
    ├── monitor_disable_route.rs
    ├── monitor_device.rs
    ├── custom_resolution.rs
    ├── amd_adl.rs
    ├── amd_adlx.rs
    ├── driver_modes.rs
    ├── driver_modes/
    │   ├── catalog.rs
    │   ├── store.rs
    │   └── provisioning.rs
    ├── driver_mode_hotkeys.rs
    ├── manual_display_state.rs
    ├── nvapi.rs
    ├── nvcpl.rs
    ├── runtime_log.rs
    ├── scaling.rs
    ├── performance.rs
    ├── sensitivity.rs
    ├── settings.rs
    ├── i18n.rs
    └── tray_win.rs
```

## 核心模块

- `src/config.rs`：查找、备份、恢复和改写 `GameUserSettings.ini`。
- `src/display.rs`：读取和切换桌面分辨率。
- `src/display_target.rs`：只读映射 Windows CCD 显示路径、Monitor PnP 设备、主显示 GDI 名称与 NVIDIA display ID。
- `src/process.rs`：检测 VALORANT 进程，并综合进程路径、父进程、Authenticode 签名和活动 TCP 连接反向 DNS 证据判定区服；进程名本身不作为区服证据。
- `src/monitor.rs`：自动模式监控线程，负责游戏启动 / 退出时的应用和恢复流程。
- `src/legacy_route_recovery.rs`：旧 cfg/ini 自动路线的持久化 journal、启动恢复与崩溃 watchdog。
- `src/monitor_disable_auto.rs`：禁用 Monitor 路线的独立自动状态机、精确引导/目标模式切换、Monitor 与桌面恢复 journal，以及崩溃 watchdog。
- `src/monitor_disable_route.rs`：禁用全部 present 且 started 的 Monitor devnode，持久化原设备状态，并通过正常退出、`Drop` 与独立 watchdog 尽力恢复本次禁用的设备。
- `src/monitor_device.rs` / `src/custom_resolution.rs`：管理 Monitor devnode，并通过 NVAPI 枚举和保存 NVIDIA custom catalog；有完整 `nvcpl.dll` CT 能力时额外发布 Windows unsupported-resolution cache，否则保留 NVAPI catalog 并明确引导用户在控制面板测试/保存。
- `src/amd_adl.rs`：通过官方 ADL2 timing override API 枚举、创建和删除 AMD 自定义模式。
- `src/driver_modes.rs`：保留统一的 crate 级驱动模式 API、稳定 ID/模式描述和跨后端验证规则；具体职责通过下列私有子模块分层，公共函数签名和持久化 schema 不变。
- `src/driver_modes/catalog.rs`：目录查询边界，负责取得当前主显示器会话并组装可供 UI/自动路线消费的稳定模式目录。
- `src/driver_modes/store.rs`：custom mode registry 与拖拽排序文件的严格校验和原子保存；不改变文件名、schema 或排序合并规则。
- `src/driver_modes/provisioning.rs`：创建、发布、删除驱动模式的工作流边界；批量失败仍由父模块的后端 cleanup guard 逆序补偿，外部模式确认语义保持不变。
- `src/driver_mode_hotkeys.rs`：校验并持久化驱动模式全局快捷键，以稳定模式 ID 关联快捷键和模式目录。
- `src/manual_display_state.rs`：保存首次手动切换前的完整桌面模式，并仅在用户显式操作时恢复。
- `src/nvcpl.rs`：`nvcpl.dll`（NVIDIA 控制面板 API）的唯一定位、加载与符号绑定入口，被 `scaling.rs` 与 `custom_resolution.rs` 共用，并负责按候选位置分类加载失败原因。
- `src/runtime_log.rs`：保留 `env_logger` 终端输出，把启用的日志追加到 `%APPDATA%\valstretch\valstretch.log`（最多保留 `.1`、`.2`、`.3` 轮转副本），并把本项目日志同步到应用内运行日志。
- `src/scaling.rs`：通过 NVAPI 尝试应用每个显示目标的 GPU 全屏缩放；核心成功后尽力同步 NVIDIA 控制面板 API 的 `0x66`，失败只报告可操作警告，并通过同一 API 读写高级缩放模式、缩放设备与 `0x67` 覆盖状态。
- `src/performance.rs`：查询和即时调整 Windows 游戏模式、控制器启动 Game Bar、Game DVR / 后台捕获和活动电源计划；只写入选中目标并回读验证，不管理原值快照或内部回滚。
- `src/sensitivity.rs`：提供 16:9 → 4:3 参考换算，以及同 DPI、同 `cm/360` 口径下基于视角旋转系数的 CS2 / VALORANT 双向灵敏度换算与结果格式化。
- `src/app_paths.rs` / `src/atomic_file.rs`：统一 `%APPDATA%\valstretch` 数据路径，以及同目录临时文件、刷新和写穿透原子替换。
- `src/recovery.rs`：系统事务共用的严格 journal 读写、事务 ID、Windows 原子替换条件重试和父进程 watchdog 握手。
- `src/autostart.rs`：唯一的 Windows 登录计划任务实现，按当前进程权限设置运行级别，以交互式用户令牌启动并在创建后回读确认；迁移时清理旧 HKCU Run 项。
- `src/settings.rs`：设置文件完整严格 schema、校验和原子保存。
- `src/i18n.rs`：编译期嵌入并加载简体中文、英文、繁体中文（台湾/香港）、日语、韩语和俄语文案资源，按稳定语言索引提供查找与插值。
- `src/app_controller.rs`：启动阶段载入的 `Settings` 所有者。Slint 回调仍生成并校验下一份完整设置后保存；控制器不持有 UI 或 Monitor 线程，避免跨线程共享可变设置。
- `src/app_runtime.rs`：后台 Monitor 运行时所有者，集中维护 cfg/ini 与 Monitor-disabled 两条自动句柄及手动 Monitor 槽位；停止和完成状态通过同一 handle API 管理。
- `src/slint_adapter.rs`：仅负责字体、版本、Toast 主题等 Rust 运行时对象到 Slint 的初始化绑定，不承载业务状态、设置持久化或 Monitor 调度。
- `src/main.rs`：Slint 事件适配、托盘、通知和 UI 层业务编排；设置状态由 `AppController` 持有，后台生命周期由 `AppRuntime` 持有，窗口绑定由 `SlintAdapter` 收口。
- `src/tray_win.rs`：Windows 托盘图标和右键菜单；登录早期 Explorer 未就绪时执行有限条件重试。

### Tips 顶层浮层

`ui/components.slint::Tips` 只绘制问号触发器，并在悬浮时通过 `absolute-position` 把窗口坐标、标题、正文和卡片尺寸发布到 `TipsOverlayState`。提示卡不在各个页面、布局行或重复列表中就地绘制，因为 Slint 的 `z` 只在当前父级的 stacking context 内生效，局部提高 `z` 仍可能被后声明的兄弟区域覆盖。

`ui/app-window.slint::AppWindow` 在所有页面和 `Dialog` 之后只声明一个 `TipsOverlay`。该组件是 Tips 卡片的唯一绘制面，使用窗口坐标和根级最高层级，因此所有使用点具有一致的覆盖行为。新增 Tips 时只配置触发器的文案、`popup-x`、`popup-width` 和必要的 `popup-height`；禁止复制提示卡、添加页面级局部 `z` 修补或改用原生 `PopupWindow`。不要给 `absolute-position` 添加 `changed` 监听：当前已验证的 Slint 路径会在 change tracker 读取窗口位置与解析 item geometry 之间形成属性递归；触发器应在 hover 开始时读取当前窗口坐标。`src/lib.rs::ui_contract_tests::tips_use_one_window_level_overlay_above_every_sibling` 锁定唯一 overlay、窗口坐标、层级关系和这项运行时约束。

Slint 的 `pure callback translate` handler 只能在 `AppWindow::new()` 返回后由 Rust 安装，但部分依赖隐式文本尺寸的绑定会在构造期间先求值。`t()` / `ta()` 因此必须依赖初始为 `false` 的 `translations-ready`；`src/main.rs` 安装 `on_translate` handler 后立即把它设为 `true`，统一使全部翻译绑定重新求值。不能删除这道初始化屏障，否则高级设置中的 `AdvancedSectionLabel` / `AdvancedHintText` 等组件可能缓存空文本，只剩控件和分隔线。

### 灵敏度换算

`src/sensitivity.rs` 是不依赖 Slint/Windows 的纯逻辑模块。`SensitivityConversion` 的 UI 索引固定为 `0=16:9 -> 4:3`、`1=CS2 -> VALORANT`、`2=VALORANT -> CS2`；非法索引不执行换算。宽高比换算使用 `0.75`：VALORANT 16:9 水平 FOV 约 `103°`，保持垂直 FOV 的 4:3 水平 FOV 约 `86.63°`，两者半视野正切比约为 `0.75`。CS2/VALORANT 双向换算按同 DPI、同 `cm/360`，分别使用 `0.022/0.07` 与 `0.07/0.022`。

输入只保留 ASCII 数字和第一个小数点；内部使用 `f64` 精确比例计算，结果四舍五入到最多三位小数并去掉末尾零，非有限值不显示。Slint 中 `x 0.75`、`x 0.314286`、`x 3.181818` 只是说明标签，不能成为公式真相来源。输入变化或切换 segmented tabs 都必须调用 Rust `convert-sens(input, index)`。说明 Tips 继续使用唯一窗口级 overlay，并为长文案显式设置足够高度。

### 驱动模式列表滚动

模式行在 `ScrollView` 内绝对定位，因此必须显式设置 `viewport-width`、按行数计算的 `viewport-height` 和同高内容容器；否则 Slint 不会推导可滚动范围，`viewport-y` 会被钳制。排序手柄关闭 ScrollView 自带拖拽平移，将局部鼠标坐标转换为滚动内容坐标，并用 16ms Timer 在上下边缘自动滚动、同步重算目标行。`src/lib.rs` 的 UI 契约测试锁定滚轮可用、跨可视区拖拽和坐标换算。

### 明暗主题过渡

主窗口明暗切换使用整页交叉淡化。Rust 在切换前只截取一次旧主题画面，保留软件渲染器返回的原始 RGBA（客户区不透明、无边框四角透明），随后立即同步新主题；Slint 把旧主题截图覆盖在新界面上，Rust 以 `8ms` 间隔更新一个 `theme-transition-progress` 数值，并用 smoothstep 曲线在 `280ms` 内将旧截图淡出。动画期间主题按钮保持不可重复触发，结束后释放截图并恢复控件自身的常规主题动画。

该实现是软件渲染约束下的性能边界：定时器内禁止重新生成、复制或设置 `Image`，只能更新透明度进度。Slint 必须保持 `1.17.1` 或更高的已验证版本；该版本修复了透明窗口 `take_snapshot()` 丢失 alpha 的问题。不得重新用 `make_opaque()` 覆盖快照 alpha，否则无边框四角会在过渡期间变成矩形；也不要改回逐帧 CPU alpha 蒙版，以免 UI 线程持续分配并替换整窗位图。`src/lib.rs::ui_contract_tests::theme_crossfade_reuses_one_snapshot_at_120_fps` 锁定单截图、`8ms` 调度、透明度绘制和动画循环不换图，`src/main.rs::icon_button_software_renderer_tests::software_renderer_animates_spinner_and_preserves_transparent_snapshot_alpha` 则实际验证透明角为 alpha 0、已绘制客户区为 alpha 255。

### 主窗口无边框与 Win10/Win11 兼容

主窗口永久使用无边框模式。Slint 固定 `no-frame: true`，winit 在创建标题为 `ValStretch` 的 HWND 时固定应用 `WindowAttributes::with_decorations(false)` 和 `with_resizable(true)`；设置、UI 和运行时均不存在原生标题栏模式或装饰切换入口。禁止调用 `Window::set_decorations()`、`SetWindowRgn`、DWM 圆角或手工改写 `WS_*`，避免 Win10/Win11 非客户区重算差异破坏 software renderer 的局部重绘缓存。窗口大小支持用户拖拽自定义（宽度无上限、高度以「页面所需高度」为下限，`window_width` / `window_height` 持久化于设置）：无标题栏窗口的系统默认 `WM_NCHITTEST` 不会产生可拖拽边缘，`main.rs::install_window_resize` 通过 WndProc 子类在边缘约 6 逻辑像素内返回 HT* 命中码、其余区域返回 HTCLIENT，并在 `WM_EXITSIZEMOVE` 时经事件循环回写窗口尺寸并保存设置；该子类不改写窗口样式，`WS_*` 仍完全由 winit 管理。页面切换的自动高度调整以用户记忆高度为下限（`resize_panel` 目标为 `max(页面所需高度, window-height)`），宽度始终保留用户当前宽度。

应用内顶部栏始终显示标题、空白拖动区、最小化和关闭。空白区调用 winit `drag_window()`，最小化使用 Slint 窗口 API，自绘关闭与系统 `CloseRequested` 都复用 `request_close()`，因此关闭到托盘和退出恢复只有一套语义。旧开发版写入的 `borderless_window` 不属于新 schema，加载时会明确拒绝整个旧文件，不会删除字段并重写。

四个圆角完全由 Slint 客户区绘制：Window 底色透明，根客户区用 `Theme.radius-window` 绘制四角，工具栏以圆角帽加矩形下半段只保留顶部两角，页面与 Dialog 之后再覆盖一圈 1px 圆角描边。工具栏与客户区统一使用 `Theme.background` 且不绘制底部分隔线，不能形成独立灰色标题带。该路径不对整窗子项使用圆角 `clip`，也不修改 HWND region，因此不会把 Win10 的按钮重绘问题重新带回。

### Windows 性能优化

`src/performance.rs` 只管理四组可明确查询和安全调整的 Windows 用户设置：

- 游戏模式：`HKCU\Software\Microsoft\GameBar` 下的 `AllowAutoGameMode=1` 与 `AutoGameModeEnabled=1`。
- 关闭控制器启动 Game Bar：UI 开关表示是否选择关闭优化；注册表值为 `0` 时视为已关闭，值缺失或非 `0` 时视为未关闭。用户开启优化开关并应用后写入 `HKCU\Software\Microsoft\GameBar\UseNexusForGameBarEnabled=0`；不卸载 Game Bar，也不屏蔽 `Win+G`。
- 后台录制：`HKCU\System\GameConfigStore\GameDVR_Enabled=0` 与 `HKCU\Software\Microsoft\Windows\CurrentVersion\GameDVR\AppCaptureEnabled=0`。
- 电源计划：用 `PowerGetActiveScheme` 读取原计划，并用 `PowerSetActiveScheme` 切换到 Windows 内置高性能计划 `8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c`。

性能优化不保存所选项目的原值，不创建 `%APPDATA%\valstretch\performance-optimization.json`。每个开关直接代表对应 Windows 功能的目标状态：拨动后只写入该项目的目标值并精确复检，再查询完整状态同步 UI；不提供恢复原始设置的入口。关闭高性能电源计划开关时写入 Windows 内置平衡计划。页面重新打开或程序重启后，状态始终以 Windows 实际查询为准。

即时应用流程为“写入单个开关目标 → 精确复检 → 返回完整状态”。写入或复检失败时不逆序恢复，已经成功写入的项目保持当前状态；UI 会刷新实际状态，并提示用户处理根因后再次拨动对应开关重试。查询和开关写入必须在 `std::thread::spawn` 中执行，禁止阻塞 Slint 事件线程。

性能页是与高级设置互斥的独立二级页面。外层只有一个页面卡片，四个项目必须使用无背景、无边框的分隔行，禁止嵌套卡片；不提供“应用所选”或独立恢复按钮。四个开关拨动后分别触发后台 `set_option(option, enabled)`，`active` 只表示最近一次 Windows 实际查询结果。系统写入期间锁定所有性能开关；成功复检后同步状态，失败时不回滚已经成功写入的项目，必须显示具体根因并引导刷新和再次拨动对应开关。该页面不在启动时修改系统，也不停止服务、不设置进程 affinity、不注入游戏进程。

## 配置处理

原有 cfg/ini 路线会定位目标区服下的 `GameUserSettings.ini`，首次应用前在原文件旁创建 `GameUserSettings.ini.valbak` 作为原始备份。禁用 Monitor 自动路线不使用这套备份/恢复语义，只做永久配置合规检查与修复。

国服安装目录自动发现支持官方启动器布局 `Tencent Games\VALORANT\live`，以及 WeGame 布局 `WeGameApps\rail_apps\无畏契约(2001715)\live`、`WeGameApps\rail_apps\VALORANT(2001715)\live` 或 `WeGameApps\rail_apps\VALORANT\live`。与进程区服识别对齐，目录名为 `无畏契约`、`无畏契约(2001715)` 或 `VALORANT(2001715)` 的 `\live` 不依赖固定父级——网吧管理系统常把游戏目录重排到自有分类目录下（如 `D:\网络游戏\无畏契约\live`）。不带应用 ID 后缀的 `VALORANT\live` 与国际服官方布局歧义，仍必须位于 `Tencent Games` 或 `WeGameApps\rail_apps` 父链之下。这些布局都直接把 `live` 作为后续配置定位的根目录。

运行中的进程区服识别不依赖绝对安装位置。国服进程路径支持 `Tencent Games\VALORANT\live`、`WeGameApps\VALORANT\live`、`WeGameApps\rail_apps\VALORANT\live`，以及任意父目录下以已确认 WeGame 应用 ID 命名的 `无畏契约(2001715)\live` 或 `VALORANT(2001715)\live`；这些规则覆盖 WeGame 客户端版本或用户安装位置导致的目录差异。国际服仍要求 `Riot Games\VALORANT\live`。不含上述发行方或应用 ID 证据的 `VALORANT\live` 保持未知区服并明确报错，不默认按国服处理。

原有路线应用拉伸时会将相关分辨率、窗口位置、黑边、动态分辨率和全屏模式字段改为目标状态。处理过程保持幂等，并保留原文件换行风格。

原有路线恢复时优先使用 `.valbak` 文件还原。没有备份的文件会跳过；禁用 Monitor 自动路线从不在退出时恢复 INI。

### `GameUserSettings.ini` 生效文件定位

国服与国际服实际加载的 `GameUserSettings.ini` 位置相反，不能把两个位置同时当作有效目标：

- 国服读取账户快照：`Config\<账户目录>\WindowsClient\GameUserSettings.ini`。`<账户目录>` 通过 `Config\WindowsClient\RiotLocalMachine.ini` 的 `[UserInfo]` 节读取 `LastKnownUser`，再匹配以该 UUID 开头的目录，因此同时覆盖纯 UUID、`-ap`、`-alpha1` 等后缀。通用 `find_ini_files()` 不把国服顶层 `Config\WindowsClient\GameUserSettings.ini` 当作生效文件；Monitor 自动配置协作会额外管理这个已存在的顶层同步文件，防止它在游戏周期中把宽屏状态重新传播到账户快照。
- 国际服读取 UE4 标准顶层位置：`Config\WindowsClient\GameUserSettings.ini`，不会改写账户快照目录中的同名文件。

典型国服结构如下：

```text
Config
├── WindowsClient
│   ├── RiotLocalMachine.ini
│   └── GameUserSettings.ini          # 国服同步文件，Monitor 自动配置协作同时维护
└── <LastKnownUser>-alpha1
    └── WindowsClient
        └── GameUserSettings.ini      # 国服实际加载的账户快照
```

`RiotLocalMachine.ini` 示例：

```ini
[UserInfo]
LastKnownUser=0609fd24-2dad-5c63-8da5-22c4854ef1f8
```

此时 `0609fd24-2dad-5c63-8da5-22c4854ef1f8-alpha1` 会命中，其他账户目录不会被改写。读不到 `LastKnownUser`、匹配不到账户目录或目标文件不存在时，国服定位明确失败，不会把顶层文件作为 fallback；账户快照存在时，Monitor 自动修复才会同时维护已存在的顶层同步文件。

### 显示、拉伸与常见字段

`[/Script/ShooterGame.ShooterGameUserSettings]` 保存 VALORANT 自己的显示、窗口、音频和硬件检测状态；`[ScalabilityGroups]` 保存 UE 画质等级；`[/Script/Engine.GameUserSettings]` 保存 UE 通用设置。游戏可在启动、退出或用户确认设置时重新写入这些值，因此排查时应读取游戏当前账户的生效文件。

显示模式和分辨率相关字段：

| 字段 | 含义 | 与拉伸的关系 |
|---|---|---|
| `ResolutionSizeX/Y` | 当前游戏渲染或窗口分辨率 | 核心目标宽高，例如 `1440x1080` |
| `LastUserConfirmedResolutionSizeX/Y` | 用户最后确认成功的分辨率，供游戏确认和回滚 | 必须与目标宽高一致，避免游戏恢复旧值 |
| `FullscreenMode` | 当前 UE 窗口模式 | 原有 cfg 路线固定为 `2`；Monitor 自动配置协作时尽力设为 `1`，失败不阻断显示事务 |
| `LastConfirmedFullscreenMode` | 最后确认成功的窗口模式 | 原有 cfg 路线固定为 `2`；Monitor 自动路线不检查、不修改 |
| `PreferredFullscreenMode` | 游戏偏好的窗口模式 | 原有 cfg 路线固定为 `2`；Monitor 自动路线明确不检查、不修改 |
| `WindowPosX/Y` | 窗口左上角坐标 | ValStretch 固定为 `0,0` |
| `bShouldLetterbox` | 是否维持原始宽高比并补黑边 | `False` 是游戏侧允许画面填满输出的关键条件 |
| `bLastConfirmedShouldLetterbox` | 最后确认的黑边状态 | 固定为 `False`，避免确认/回滚后重新加黑边 |
| `bUseDynamicResolution` | 是否允许动态改变内部渲染分辨率 | 固定为 `False`，避免目标分辨率被动态调整 |

`FullscreenMode`、`LastConfirmedFullscreenMode` 与 `PreferredFullscreenMode` 使用 UE `EWindowMode` 数值：

| 值 | UE 模式 |
|---:|---|
| `0` | `Fullscreen`，全屏 |
| `1` | `WindowedFullscreen`，全屏窗口模式（无边框全屏） |
| `2` | `Windowed`，窗口模式 |

原有 cfg/ini 路线经过实测后明确把三个窗口模式字段都写为 `2`，不能只修改其中一个。禁用 Monitor 自动路线是另一套边界：`FullscreenMode` 必须存在且为 `1`；`LastConfirmedFullscreenMode` 和 `PreferredFullscreenMode` 不是该路线的拉伸模式字段，原值必须保留。

其他常见字段：

| 字段 | 含义 |
|---|---|
| `DefaultMonitorDeviceID` / `DefaultMonitorIndex` | 游戏当前选择的 Windows Monitor 设备与序号 |
| `LastConfirmedDefaultMonitorDeviceID` / `LastConfirmedDefaultMonitorIndex` | 最后确认成功的 Monitor 设备与序号 |
| `bUseVSync` | 垂直同步开关 |
| `FrameRateLimit` | 游戏帧率上限；`0.000000` 通常表示此字段不限制帧率 |
| `DesiredScreenWidth/Height` | UE 自动配置使用的期望尺寸，不等同于当前实际分辨率 |
| `LastUserConfirmedDesiredScreenWidth/Height` | 最后确认的期望尺寸 |
| `bUseDesiredScreenHeight` | 是否根据 `DesiredScreenHeight` 推导分辨率；为 `False` 时判断当前分辨率必须看 `ResolutionSizeX/Y` |
| `LastRecommendedScreenWidth/Height` | 硬件检测推荐尺寸；`-1` 表示没有有效结果 |
| `LastCPUBenchmarkResult` / `LastGPUBenchmarkResult` | UE CPU/GPU 硬件基准结果；`-1` 表示没有有效结果 |
| `LastGPUBenchmarkMultiplier` | GPU 基准结果倍率 |
| `bUseHDRDisplayOutput` | HDR 输出开关 |
| `HDRDisplayOutputNits` | HDR 目标亮度，仅在 HDR 输出开启时相关 |
| `AudioQualityLevel` / `LastConfirmedAudioQualityLevel` | 当前与最后确认的音频质量等级 |

`DesiredScreenWidth=1280`、`DesiredScreenHeight=720` 不表示游戏当前一定运行在 `1280x720`。当 `bUseDesiredScreenHeight=False` 时，实际配置仍以 `ResolutionSizeX/Y` 为准。

`[ScalabilityGroups]` 中的 `sg.ViewDistanceQuality`、`sg.AntiAliasingQuality`、`sg.ShadowQuality`、`sg.GlobalIlluminationQuality`、`sg.ReflectionQuality`、`sg.PostProcessQuality`、`sg.TextureQuality`、`sg.EffectsQuality`、`sg.FoliageQuality` 与 `sg.ShadingQuality` 是 UE 画质等级，通常使用 `0..=3` 表示从低到高。它们不控制窗口模式或拉伸，ValStretch 不修改这些字段。

### 真实拉伸不是单一 INI 开关

配置中不存在单独的 `StretchMode` 字段。`bShouldLetterbox=False` 是 ValStretch 主动使用的 UE 黑边控制字段，只负责禁止游戏通过黑边保持宽高比；不能把它直接认定为当前国服客户端游戏 UI 中“拉伸模式”选项的持久化字段。

实机按单变量验证时，仅切换游戏内“拉伸模式”、不改分辨率和窗口模式，两份候选 `GameUserSettings.ini` 的内容、文件长度、最后写入时间和 SHA-256 均保持不变；账户目录内也没有发现另一个明确的 `stretch`、`aspect`、`fill` 或 `letterbox` 持久化键。此前同时观察到 `bShouldLetterbox`、`FullscreenMode`、分辨率、窗口位置和 Monitor 绑定变化，是应用窗口模式/分辨率时的一组联动写入，不能归因于“拉伸模式”单独触发。当前证据只能确认该 UI 选项未在游戏运行期间写入这两份 INI，不能排除游戏退出、账户云同步或其他内部状态在不同阶段处理该选项。

ValStretch 的完整真实拉伸仍需要三个状态域同时成立：

```text
游戏渲染分辨率
ResolutionSizeX/Y = 1440x1080
        ↓
游戏不补黑边
bShouldLetterbox=False
        ↓
Windows 桌面切换到同一个 1440x1080 模式
        ↓
NVIDIA/AMD 驱动使用全屏 GPU 缩放
        ↓
4:3 画面横向填满 16:9 显示器
```

因此各字段和外部状态的职责是：

- `ResolutionSizeX/Y` 决定游戏渲染多少像素。
- `bShouldLetterbox` 决定游戏是否主动保留宽高比并补黑边。
- `FullscreenMode` 及其确认/偏好字段决定 UE 窗口模式。
- Windows 显示模式决定桌面输出分辨率。
- NVIDIA/AMD 驱动缩放决定非原生宽高比最终是全屏拉伸、保持比例还是不缩放；该状态不保存在 `GameUserSettings.ini` 中。

仅修改 INI 而不切换桌面模式和 GPU 全屏缩放，不能保证得到真实拉伸；仅切换桌面分辨率而保留 `bShouldLetterbox=True`，游戏仍可能显示黑边。

### ValStretch 的精确改写边界

以目标 `1440x1080` 为例，`config::apply_stretched()` 会把以下键修改或补齐为：

```ini
ResolutionSizeX=1440
ResolutionSizeY=1080
LastUserConfirmedResolutionSizeX=1440
LastUserConfirmedResolutionSizeY=1080
WindowPosX=0
WindowPosY=0
bShouldLetterbox=False
bLastConfirmedShouldLetterbox=False
bUseDynamicResolution=False
LastConfirmedFullscreenMode=2
PreferredFullscreenMode=2
FullscreenMode=2
```

已有键会在原位置精确改写；缺失键会补入目标 UE 设置节。`FullscreenMode` 缺失时固定插在 `HDRDisplayOutputNits` 之后，没有该锚点时才补入目标节。改写保留 CRLF/LF 风格并保持幂等，重复应用不会继续增加重复键。

ValStretch 不修改显示器设备 ID、`DesiredScreenWidth/Height`、VSync、帧率上限、HDR 开关、音频质量、硬件基准结果或 `[ScalabilityGroups]` 画质等级。原有 cfg/ini 路线会先创建 `.valbak` 再改写；禁用 Monitor 手动路线与驱动模式管理不会读取或修改 `GameUserSettings.ini`。

### 禁用 Monitor 自动路线的配置协作提示

禁用 Monitor 自动路线使用独立的 `inspect_monitor_auto_config()`、`repair_monitor_auto_content()` 和 `repair_monitor_auto_config_files()`，不调用 `apply_stretched()`。这些字段是可选的配置协作提示，不是 Monitor、桌面模式或自动流程的开启门禁：

```ini
bShouldLetterbox=False
bLastConfirmedShouldLetterbox=False
FullscreenMode=1
```

如果用户配置了对应区服目录并且文件可读，程序会检查这三个字段是否位于 `[/Script/ShooterGame.ShooterGameUserSettings]`；`[/Script/Engine.GameUserSettings]` 中的同名键不参与判断。三个字段缺失或值不符时，程序会尽力调用修复函数，但修复失败、目录未配置、配置文件不存在或无法读取都只产生警告，不阻止自动拉伸开启或本局显示事务。

早期开发版本曾把这三个字段错误写入 Engine 节。当前修复函数会删除 Engine 节中的三个精确协作键，只保留 ShooterGame 节中的合规值；Engine 节其他字段不变。分辨率、确认分辨率、窗口位置、动态分辨率、`LastConfirmedFullscreenMode`、`PreferredFullscreenMode` 及其他字段全部不检查、不修改。修复保留 CRLF/LF 并保持幂等。

国服 Monitor 自动路线在能够定位配置时同时检查并修复 `LastKnownUser` 账户快照和已存在的顶层 `WindowsClient\GameUserSettings.ini` 同步文件；国际服仍只处理标准顶层文件。两份文件不合规时报告具体路径和原因，但不影响 Monitor/桌面事务。

配置修复仍是永久操作：不创建 `.valbak`、不写持久化 INI 快照、不进入 Monitor 自动 journal，也不在游戏退出、关闭自动模式或退出程序时恢复。多文件修复先把全部原文保存在内存中；写入前同时检查配置文件及其所在目录的只读属性，并按“文件”“目录”或“两者”明确报告阻塞路径；任一原子写入失败时回写此前已修改文件并聚合错误。修复失败只通过警告、日志和 Toast 引导用户处理对应路径，随后可在游戏内手动设置“全屏无边框窗口”和“填充”；处理后可关闭并重新开启自动模式重试。

## 自动模式流程

两条路线使用独立状态机。传统 cfg/ini 路线和禁用 Monitor 自动路线都读取 `ValorantProcess` 的区服判定；禁用 Monitor 自动路线额外使用经过验证的进程签名、父进程和活动连接反向 DNS 线索。`VALORANT-Win64-Shipping.exe` 进程名只用于找到候选 PID，不能单独确定区服。

原有 cfg 自动路线由 `src/monitor.rs` 管理：

```text
等待游戏启动
  -> 检测区服和配置路径
  -> 稳定排序并保存本次目标配置文件列表
  -> 读取并校验当前桌面分辨率
  -> 持久化精确 ini/原分辨率 journal 并启动 watchdog
  -> 备份并改写配置文件
  -> 切换到目标分辨率
  -> 等待游戏退出
  -> 按本次保存的精确文件列表恢复配置文件
  -> 恢复桌面分辨率
```

原有 cfg 自动路线把 ini 与桌面模式作为一次持久化事务处理。目标 ini 为空时不读取或修改显示状态；读取原始桌面分辨率失败或返回无效尺寸时不修改任何 ini。分辨率快照有效后，程序先把稳定排序后的精确 ini 列表、原始桌面分辨率、事务 ID 和阶段写入 `legacy-route-transaction.json`，完成独立 watchdog 冷启动握手后才允许首次改写。逐个改写 ini 前会先把路径加入本次“已尝试”列表，因此即使备份或写入过程中失败，即时补偿也会尝试从保留最早原文的 `.valbak` 恢复该文件。任一 ini 改写、目标桌面模式切换或 active 阶段持久化失败后，补偿会继续恢复全部已尝试文件，并在所有文件处理结束后始终尝试恢复原始桌面分辨率；单项失败不会中断后续恢复，最终错误会同时包含应用根因、每个恢复失败的文件路径和桌面恢复错误。补偿不删除 `.valbak`，也不改走其他分辨率路线。

事务成功后，活动状态和持久化 journal 都保存本次实际目标的精确 ini 路径和原始桌面分辨率。游戏退出、关闭自动模式和程序退出均使用这份快照恢复，不重新扫描配置目录，避免账户切换、文件增删或目录变化导致恢复对象漂移；全部 ini 和桌面恢复成功后才删除 journal，任何恢复失败都会保留它。ValStretch 被强制终止时，watchdog 在父进程退出后按 journal 尽力恢复全部记录文件并始终恢复桌面分辨率；应用启动时也会在创建 UI 前处理遗留 journal，失败时保留准确对象、原因和重试步骤。区服识别、进程退出句柄创建、ini 应用或桌面切换任一阶段失败时，状态机会锁定该游戏 PID，只发送一次错误并保持游戏运行状态；该 PID 存续期间不再修改 ini、桌面模式或 GPU 缩放。PID 退出后失败锁解除，新 PID 可以应用；关闭再重新开启自动模式会创建新的监控实例，因此也可以主动重试仍在运行的游戏。

禁用 Monitor 自动路线由 `src/monitor_disable_auto.rs` 管理。自动页不要求用户选择区服；状态机发现 VALORANT PID 后，从该进程路径、父进程、有效 Authenticode 签名以及活动 TCP 连接的反向 DNS 名称综合识别区服。数字签名和网络探测在后台执行；cfg 协作最多等待 300ms 获取签名和网络补充证据。证据冲突或仍未知时跳过本 PID 的 cfg 检查与修改并发出警告，显示器事务照常继续：

```text
等待游戏进程并综合识别区服
  -> 仅在区服证据无冲突时选择对应配置根并尽力检查配置；未知时跳过 cfg 协作
  -> 复检 1280x882 和稳定目标 mode_id
  -> 保存完整原始 DisplayModeSnapshot
  -> 要求全部 present Monitor 均处于 started 状态；检测到手动禁用时明确报错并停止本局
  -> 持久化 Monitor/显示 journal 并启动 watchdog
  -> 禁用全部目标 Monitor
  -> 精确应用并验证 1280x882 引导模式
  -> 等待游戏窗口稳定采用 1280x882，尝试同步桌面合成并重新验证
  -> 按用户设置的引导停留时间等待
  -> 精确应用并验证所选目标模式
  -> 只读采样实际桌面模式、游戏窗口与前台 PID，等待同一 PID 退出
  -> 逆序启用 Monitor
  -> 恢复完整原始桌面模式
```

该路线不备份或恢复任何旧 INI 内容；如果多源证据明确识别区服且对应目录可用，开启自动模式时会尽力修正三个配置字段，处理新 PID 前和确认退出后也会再次尽力检查。目录缺失、文件不可读、字段不合规或修复失败只发出带具体路径和重试步骤的警告，自动模式、Monitor 操作和桌面模式事务继续执行；用户仍可直接在游戏内手动改变这些字段。用户关闭自动模式、退出 ValStretch 或退出状态不确定时不写运行中游戏的 INI。每次显示模式切换仍按设备名、宽、高、色深和刷新率精确验证，不使用同尺寸或刷新率 fallback。恢复时会把完整快照提交给 `ChangeDisplaySettingsExW`；回读验证只豁免 `dmDisplayFixedOutput`，因为 NVIDIA 等驱动会按当前独立持久化的缩放策略把 `DMDFO_DEFAULT` 规范化为 `DMDFO_STRETCH`。设备名、分辨率、色深、刷新率、显示 flags、方向和坐标仍必须与快照一致。应用失败的 PID 进入 `FailedForPid` 并等待该 PID 退出，避免轮询重试导致反复闪屏。

Monitor 自动 journal 的每个阶段通过同目录临时文件、flush 和 `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` 原子更新。Windows 安全软件或只读扫描句柄短暂占用目标文件时，仅对 `ACCESS_DENIED`、`SHARING_VIOLATION` 和 `LOCK_VIOLATION` 做最长 2 秒的条件重试；文件可替换后立即继续，其他错误立即进入恢复。

自动 journal 使用严格 schema 2：`display_source` 保存禁用前核验的 Monitor 接口路径和 instance ID，`monitors` 永远是事务前已启动设备的不可变快照。预检、每局重检和恢复按该物理身份唯一匹配当前活动路径，再更新 GDI 编号；恢复不读取 `custom-mode-registry.json`，模式列表的增删不再影响恢复身份。复制显示产生多个目标、缺失身份或设备实例改变均明确拒绝，禁止按显示器型号或 GDI 编号猜测。旧 schema 1 不迁移、不删除；升级前应让旧版完成恢复，旧版无法恢复的记录必须保留并由开发者结合用户实机核对。自动运行期间的面板操作只改变即时状态，退出自动事务仍恢复原始快照。

Active 期间每秒只读采样桌面模式、可见且非最小化游戏窗口的客户区及前台 PID；首次观察、变化及每 30 秒心跳写入 `auto_active_observation`。目标失配时额外记录 Monitor 状态，UI 显示状态变化及实际桌面尺寸，恢复匹配后更新状态。该观察不会自动重试模式切换，也不把切换焦点本身视为失败；读取失败保留错误。`findings.json` 的 `active_display_changes` 汇总变化和恢复，日志均标记非原子采样，不推断驱动或游戏是原因。

看门狗诊断记录父/子 PID、可执行文件、握手路径、等待上限、握手内容长度和事务 ID 是否匹配，以及提前退出码、超时耗时与终止结果。子进程单独记录已就绪并等待父进程、父进程退出及 journal 被正常移除，便于区分仍在等待与启动/恢复失败；未配对的操作开始事件不等于崩溃或成功。

开启前同步预检管理员权限、自动 Monitor journal 与两个手动状态域的冲突、稳定目标模式。遗留的自动 Monitor journal 不再直接阻止开启：开启时先以同一恢复入口就地恢复（成功即删除 journal 并继续），恢复失败才拒绝开启并保留 journal，错误说明失败原因与重试方式；未提权时先弹出 UAC 确认，用户同意后关闭当前实例并用 `runas` 启动管理员实例，旧实例释放单实例锁后管理员实例继续启动。区服配置定位和修正属于可选协作：不可用时保留具体目录、文件与系统错误并显示警告，但不阻止创建或复用 `1280x882` 引导模式。引导模式按当前主显示器刷新率发布到 Windows 模式目录后与目标一起精确验证。预检结束直接把最终模式目录交给 UI，运行期间禁止异步目录刷新。

检测到游戏进程后，状态机综合进程路径、父进程、签名和活动连接证据识别区服；证据不足或冲突时跳过 cfg 协作，不影响显示事务；因此网吧网络盘、云盘或受权限限制而无法查询映像路径时，只要本机仍能枚举到游戏 PID，自动周期就可以继续。识别出的区服配置目录若可用则尽力检查和修正，不可用只显示警告。随后状态机枚举全部 present Monitor，并要求它们都处于 started 状态。Monitor 自动模式会自行禁用和恢复设备；若用户已在设备管理器中手动禁用任一 Monitor，本局会在创建 journal、启动 watchdog 或改变显示状态之前失败，错误明确要求先重新启用全部 Monitor、完全退出 VALORANT 后重新启动游戏。显示硬条件通过后仍不会立即禁用 Monitor：必须先等待该 PID 创建可见、非最小化且客户区稳定的顶层游戏窗口。精确应用并回读验证 `1280x882` 后，状态机还会等待游戏窗口客户区连续三次精确采用 `1280x882`，尝试执行 `DwmFlush`，并重新读取 Windows 模式确认设备名、宽高、色深和刷新率仍精确匹配。禁用 Monitor 后若 `DwmFlush` 明确返回 `DWM_E_COMPOSITIONDISABLED (0x80263001)`，会记录带重试指引的警告并继续；其他 DWM 错误仍会中止并完整恢复。随后进入持久化的 `WaitingForGuideDelay` 阶段，按 `monitor_auto_guide_delay_ms` 停留后才切换最终目标。停留等待按短间隔检查游戏退出与自动模式停止信号；60 秒窗口就绪超时和 15 秒引导采用超时只作为失败上限。窗口未就绪、未采用引导模式、显示模式复检失败、游戏提前退出或用户停止时不调用目标模式并立即走完整恢复。

Authenticode 签名和活动 TCP 连接反向 DNS 在后台探测；自动路线最多等待 300ms 获取签名和网络补充证据。反向 DNS 只从远端 IP 尝试获得 PTR 名称，无法证明该连接的原始域名，也可能受共享 CDN、IPv6、缺少 PTR 或 DNS 延迟影响，因此只作中等可信度提示。证据冲突或等待超时均保持区服未知，不把 `monitor_auto_region`、某个已配置目录或进程名当作默认答案。

游戏退出、关闭自动模式、切换路线和退出程序复用同一停止/恢复入口。任一 Monitor 启用失败时仍继续启用其他设备并始终尝试恢复桌面模式，最后聚合错误；恢复失败时保留 journal。

## 禁用 Monitor 路线

`resolution_route = 1` 同时支持自动和手动视图。两者复用驱动模式目录、预设/自定义创建、稳定模式 ID、排序和状态列表，但拥有不同事务边界：手动视图由用户分别控制 Monitor 与桌面模式；自动视图由本地游戏 PID 和多源区服判定驱动完整游戏周期，配置检查只提供非阻断协作。

自动页不显示区服选择。目录状态仍可在高级设置中分别查看；目录不是开启自动模式的前置条件，也不提供“修改配置”按钮。状态机只在运行进程的区服被明确识别后对对应配置做尽力修正，区服未知或冲突时跳过 cfg 协作；目录和失败详情由高级设置、日志和警告通知负责。引导状态始终明确显示 `1280x882`，用户仍需从已登记模式中明确选择稳定目标 ID。自动模式开启后，区服绑定、目录、路线、视图、创建、删除、立即应用、目标重选、排序和模式快捷键锁定，直到停止线程完成当前恢复。Monitor 面板仅在事务 Active 阶段（包含显示状态失配）允许临时开关，不改变退出后的恢复目标。

手动视图把四类状态作为相互独立的操作域：

1. **Monitor 设备状态**：用户可在 APP 内显式“禁用监视器”或“开启监视器”。禁用时只记录并处理本次操作前处于 started 状态的 present Monitor，恢复时按逆序重新开启。
2. **驱动自定义模式**：用户可同时选择 1440×1080、1280×960、1920×1440 三个预设，并可勾选一组自定义宽、高和整数刷新率，再批量写入当前主显示对应的 NVIDIA/AMD 驱动。预设沿用当前主显示器刷新率，自定义项使用输入的 `1..=1000Hz`；只有宽、高和刷新率都相同才视为重复，同一分辨率的不同刷新率可分别创建。批量中任一项失败会逆序删除本批已创建项。
3. **桌面模式**：切换驱动模式前只在第一次保存完整原模式；后续切换不覆盖。Monitor 开启、APP 正常退出或崩溃恢复都不会自动改回桌面分辨率。用户只能点击“恢复原始分辨率”按完整快照恢复并清理记录；应用不提供将当前模式重设为原始模式或直接清除快照的入口。恢复失败必须明确报错，不按分辨率大小或所谓原生模式猜测新的恢复基准。
4. **全局快捷键**：每个已创建或登记的可应用模式最多绑定一个快捷键，绑定通过稳定模式 ID 跟随模式，不受拖动排序、刷新目录或重启影响。快捷键触发与列表“应用”按钮复用 `manual_display_state::switch_primary_mode(mode_id, active_transaction_id)`，只切换主显示器的分辨率、色深和刷新率并维护原模式快照，不改写 VALORANT ini，也不提交 NVIDIA 缩放设置。存在手动 Monitor journal 时，只有当前进程持有的活动 handle 与 journal 事务 ID 一致且阶段为 `Active` 才允许切换；遗留、错配和阶段异常全部明确拒绝。

显式创建/复用分辨率要求当前显示源具有非空物理路径。重新添加时用当前已核验身份替换同一模式、同一 GDI 下的空路径登记，不能仅因空路径项能按 GDI 匹配就返回已登记；其他物理设备的完整登记不迁移。Monitor 已禁用且无法取得身份时提示先启用并刷新，不再持久化新的空路径归属。

NVIDIA CT 诊断按 `NvCplApiCTCalc`、`NvCplApiCTTest(Set/Save/Revert)` 分阶段记录操作开始、原始返回码、实际 GPU/display 地址和调用前后完整 timing。创建请求关联 NVAPI display ID 和预期 fingerprint；保存失败额外采集环境。仅 Revert 返回成功才报告 Set 已撤销，Set 未确认成功和 Revert 失败分别保留真实状态。用户错误包含请求宽高、刷新率、色深及控制面板核验/导出诊断的步骤，不把状态码 1 猜成刷新率上限，也不会自动降频或切换 backend。

`EnumDisplaySettingsW` 返回的 Windows/PC 模式只作为创建时的隐藏查重来源，不会在刷新时全量展示。用户在 ValStretch 中选择预设时，若 Windows 已有相同宽高、色深和刷新率的模式，则验证其精确 `DEVMODEW` 可应用并把这一项登记到驱动模式目录，不再向 NVAPI/ADL 重复提交驱动自定义 timing；未被用户选择的其他 PC 模式不进入目录。复用项应用时直接切换已验证的精确 Windows `DEVMODEW`，不进入只适用于 NVIDIA/AMD 厂商目录的发布流程；从 ValStretch 列表移除时只注销引用，不删除驱动中的实际模式。UI 将这些可操作项统一列在“可应用分辨率”下；默认按创建/登记顺序倒序排列，最新模式在顶部，用户拖拽后的顺序写入独立状态文件并跨刷新、重启保留，之后新增模式仍自动插到顶部。当前主显示器的宽高和刷新率与某项一致时，该项显示“使用中”标识，刷新率匹配允许 `0.05Hz` 的驱动上报误差。标记为“使用中”的项会同时禁用应用和删除按钮，删除 API 也会在刷新主显示器状态后拒绝删除或注销当前模式。

驱动模式 registry 以 GPU vendor 与 GDI 显示源名作为归属范围；`monitorDevicePath` 只保留为诊断元数据，不参与模式归属判断。禁用 Monitor devnode 时 Windows 会把活动 CCD target 的 `monitorDevicePath` 暂时清空，但 adapter LUID、source ID、target ID、GDI 显示源和驱动模式目录保持不变，因此禁用/开启 Monitor 不得让同一显示源下已登记的模式消失、失去所有权或被重复登记。不同 GDI 显示源的登记项仍严格隔离。

手动 Monitor 事务在正常退出、`Drop` 和 watchdog 中都会尝试开启本次禁用的 Monitor；其桌面快照仍只由用户显式恢复。自动 Monitor 事务则在游戏退出、停止、退出和 watchdog 恢复中先逆序启用 Monitor，再恢复本周期的完整原始桌面模式。两种路线的驱动自定义模式都长期保留，退出时不删除；删除只能由用户显式触发。删除 ValStretch 未登记所有权的外部模式前，UI 必须再次确认。

全局快捷键支持逻辑主键 `A-Z`、主键盘 `0-9`、`F1-F24` 及常用 OEM 标点键（`` ` - = [ ] \ ; ' , . / ``），修饰键可使用 `Ctrl`、`Alt`、`Shift`、`Win`，也允许无修饰键。字母通过 winit 的 `key_without_modifiers()` 按当前键盘布局解析，数字、功能键与标点按主键盘物理位置识别；例如 `{`、`|`、`<`、`>`、`?` 分别规范化为 `Shift + [`、`Shift + \`、`Shift + ,`、`Shift + .`、`Shift + /`，与 Windows `RegisterHotKey` 的 VK 语义保持一致。托盘的 message-only 窗口统一附加 `MOD_NOREPEAT`，在 `WM_HOTKEY` 中按消息携带的修饰键与 VK 匹配当前稳定模式 ID，再发送回 Slint 主线程；因此已排队的旧注册 ID 不会在集合更新后误触发其他模式，主窗口最小化、隐藏到托盘或游戏位于前台时仍能处理。仅当 ValStretch 运行且 `resolution_route = 1` 时注册快捷键，切换到原有路线或退出时全部注销。打开录入弹窗会临时注销本应用的快捷键，取消后恢复原集合；保存采用原子更新，任一新组合注册失败时撤销新集合并恢复旧集合，只有 Windows 注册成功后才更新持久化状态。应用内重复组合或被系统/其他程序占用的组合不会覆盖旧绑定。

注册集合只包含当前主显示器模式目录中仍存在的绑定。模式暂时不在目录时保留磁盘绑定且不注册；它再次出现后自动恢复注册。成功删除或注销模式时同时移除绑定并注销对应快捷键。

NVIDIA 驱动 custom catalog 始终通过公开 NVAPI 枚举。创建时优先使用 `nvcpl.dll` CT：按 `NvCplApiCTCalc` 的 AUTO timing 保存并发布 unsupported-resolution cache，Windows 模式目录会得到逻辑分辨率；CT 发布的 Add/Flush/Refresh 任一步失败都会记录已完成阶段，并在清理后提示 cache 可能残留。`NvCplApiCTCalc` 拒绝时返回类型化错误 `custom_resolution::CtCalcRejected`：驱动按显示器 EDID 能力判定，分辨率超限（实测原生 1080p 屏对高度超过 1080 的自定义模式连 60Hz 也拒绝）与刷新率不可用都可能是根因，UI 层经 downcast 用 `runtime.driver_modes_create_failed_ctcalc`（七语言）给出与根因一致的引导，不得单一归因于刷新率。若控制面板组件缺失、接口不完整或初始化失败，则使用 NVAPI 的 `GetTiming` / `TryCustomDisplay` / `SaveCustomDisplay` 保存 custom catalog，并在保存后恢复 trial，再重新枚举确认新增项所有权。保存后的重新枚举或所有权确认失败时，cleanup guard 会按实际 backend 清理本次保存项；若 NVAPI catalog 已保存但 Windows 模式目录暂不可见，则保留 catalog、registry 和 backend，明确标记为待发布，并要求用户在 NVIDIA Control Panel 的“更改分辨率 -> 自定义”中测试、保存后刷新。cache 补发使用独立的最小能力会话，只要求 Init、Add/Flush/Refresh 和 Close，不要求 CTCalc/CTTest/CTDelete。registry 单独保存 backend；无法可靠推断来源的历史条目可无破坏地尝试 cache 发布，删除时只对 NVAPI 枚举出的精确 fingerprint 使用公开 NVAPI，并明确提示旧 CT cache 可能仍需在控制面板手动清理。

缩放设置与 CT 链路共用 `src/nvcpl.rs` 的能力加载器：`nvcpl.dll` 不是 NVIDIA App 独有组件，加载器按固定顺序探测 `%ProgramFiles%\NVIDIA Corporation\NVIDIA App\NvCpl` → `%ProgramFiles%\NVIDIA Corporation\Control Panel Client`（传统 NVIDIA 控制面板）→ `HKLM\SOFTWARE\NVIDIA Corporation\Global\NvCplApi\Path` 登记目录 → `%SystemRoot%\System32` 四处，重复路径只探测一次，因此只安装了驱动 + 控制面板、没有 NVIDIA App 的机器同样可用。加载失败时每个候选的路径、存在性和 Windows 错误都会保留并合并上报；仅当全部候选都属于“文件不存在 / `0x8007007E` / `0x80070485`”才引导重新安装 NVIDIA 显卡驱动并保留控制面板组件，或从 NVIDIA 官网安装 NVIDIA App，其他错误（如 `0x80070005` 拒绝访问）引导修复/更新驱动与控制面板组件并检查安全软件，不得误报为未安装 NVIDIA App。连一个候选位置都无法探测（`ProgramFiles`、注册表项与 `SystemRoot` 都不可读）时，错误直接说明没有可探测的安装位置，并要求恢复 `ProgramFiles` 后重新登录 Windows。已加载的 `nvcpl.dll` 缺少导出时，错误点明实际加载来源与路径，判定为组件版本过旧并指向更新驱动/控制面板组件或安装最新版 NVIDIA App。AUTO policy 拒绝某个宽高/刷新率时立即报错，不能把显式公式计算成功误判为可保存。逻辑尺寸与后端扫描尺寸允许不同，例如 1980×1440 可对应 1984×1440 timing；cache 始终写逻辑尺寸。

AMD 使用 ADL2：先调用 `ADL2_Display_ModeTimingOverrideX3_Get` 让驱动生成完整 timing，再把返回的 `ADLDisplayModeInfoX2` 原样交给 `ADL2_Display_ModeTimingOverrideX2_Set`。现代 AMD 驱动上的 Set/Delete 会立即持久化，而 `ADL2_Flush_Driver_Data` 在该 timing override 路径固定返回错误，因此实现不调用 flush；持久化结果通过销毁 context 后重新创建 context 并重新枚举来验证，不提供成功 fallback。

## 构建

Windows MSVC 工具链：

```cmd
cargo build --release
```

日常 `release` 关闭 LTO、使用 8 个 codegen unit 并启用增量编译，用于快速验证优化构建。最终分发构建使用保留 fat LTO、单 codegen unit 并关闭增量编译的 `dist` profile：

```cmd
cargo build --profile dist
```

需要降低编译并行压力时，可为两种 profile 显式限制 Cargo 作业数：

```cmd
cargo build --release --jobs 1
cargo build --profile dist --jobs 1
```

普通 release 产物：

```text
target\release\valstretch.exe
```

最终分发产物：

```text
target\dist\valstretch.exe
```

核心逻辑测试（硬件探针默认忽略）：

```cmd
cargo test --no-default-features --lib
```

Windows GUI 桥接层测试与静态质量门禁：

```cmd
cargo test --bin valstretch -- --test-threads=1
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
```

完整 Windows 目标类型检查：

```cmd
rustup target add x86_64-pc-windows-gnu
cargo check --target x86_64-pc-windows-gnu
```

## 发布脚本

发布脚本位于：

```text
scripts\release.cmd
```

普通发布包：

```cmd
scripts\release.cmd
```

脚本使用 `dist` profile。在需要降低构建并行压力的机器上，可显式限制 Cargo 作业数（`0` 或省略表示使用 Cargo 默认值）：

```cmd
scripts\release.cmd -Jobs 1
```

脚本进入仓库后会先运行 `cargo fmt --all -- --check`，格式不符合时在测试和 `dist` 构建前停止，并提示执行 `cargo fmt --all` 修复。

普通发布使用：

```text
target\dist\valstretch.exe
```

加壳发布包：

```cmd
scripts\release.cmd -Pack
```

加壳发布使用：

```text
target\dist\valstretch.vmp.exe
```

包内文件名始终为：

```text
valstretch.exe
```

发布包当前只包含可执行文件，不包含 README。

脚本会生成：

```text
dist\valstretch-<version>-windows-x64.zip
dist\SHA256SUMS.txt
```

`SHA256SUMS.txt` 包含包内 exe 和 zip 的 SHA256。

## GitHub Actions 发布

自动发布工作流位于：

```text
.github/workflows/release.yml
```

推送匹配 `v*` 的 Tag 会触发 Windows `windows-latest` 构建。工作流会先运行格式检查，再校验 Tag 必须与 `Cargo.toml` 的 package version 完全一致，然后运行核心测试、Windows GUI bridge 测试和 Clippy，最后调用 `scripts\release.cmd -SkipTests -Jobs 2` 构建 `dist` profile 并生成：

```text
dist\valstretch-<version>-windows-x64.zip
dist\SHA256SUMS.txt
```

发布工作流调用 `release.cmd` 时不会传入 `-Pack`，因此 ZIP 中发布的是 `target\dist\valstretch.exe`，即未经过 VMProtect 的普通构建。发布包校验只允许主程序 `valstretch.exe`，不会把 `display-probe.exe` 放入 ZIP。构建产物同时上传为 Actions artifact；工作流使用内置 `GITHUB_TOKEN` 创建或更新 GitHub Release，并上传 ZIP 与校验文件，不需要额外保存长期访问令牌。

也可以在 Actions 页面手动运行 `Windows Release`，填写与 `Cargo.toml` 完全一致的 Tag，例如当前版本使用 `v0.5.7`，并选择 Draft / Prerelease。若该 Tag 尚不存在，Release 步骤会把它创建在本次手动运行所选提交上；若 Tag 已存在，工作流会切换到该 Tag 的提交重新构建，并创建 Release 或覆盖已有 Release 的资产，避免发布内容与 Tag 指向的源码不一致。预发布版本使用与 package version 一致的 Tag（例如 package version 为 `0.5.7-rc.1` 时使用 `v0.5.7-rc.1`），并会自动标记为 prerelease。

## VMProtect 发布注意事项

`-Pack` 不会调用 VMProtect，也不会调用 UPX。它只负责把已经生成好的 `target\dist\valstretch.vmp.exe` 复制进发布包，并在包内命名为 `valstretch.exe`。

建议流程：

```text
cargo build --profile dist
  -> VMProtect 生成 target\dist\valstretch.vmp.exe
  -> 测试 target\dist\valstretch.vmp.exe
  -> release.cmd -Pack
  -> 解压 dist zip 并测试包内 valstretch.exe
```

如果 VMProtect 已启用“压缩输出的文件”，不要再使用 UPX 二次压缩。

不建议保护 GUI 入口、Slint runtime、窗口回调、托盘回调、Win32 消息过程等框架和系统回调路径。优先保护小而稳定的核心判断或关键逻辑函数。

## 拉伸实现说明

真实拉伸依赖两部分：

1. 游戏配置进入目标 4:3 状态。
2. 桌面和 GPU / 显示器缩放进入全屏拉伸状态。

`1440x1080`、`1280x960`、`1920x1440` 可作为批量预创建项写入 NVIDIA/AMD 驱动。切换失败时会直接报告当前主显示映射或驱动拒绝原因，不会改走另一条路线。

若仍有黑边，需要用户在显卡控制面板或显示器 OSD 中把缩放方式设为全屏。

高级设置中的 NVIDIA 缩放模式、缩放设备和缩放模式覆盖通过控制面板 API（`nvcpl.dll`）直接读取并写入 NVIDIA 驱动的对应设置；该组件由 NVIDIA 控制面板或 NVIDIA App 提供，两者任一即可，不要求安装 NVIDIA App。模式使用驱动的原始枚举值（全屏幕 `1`、纵横比 `2`、无缩放 `3`、整数缩放 `4`），设备使用 GPU `1`、屏幕 `2`；UI 序号通过强类型映射转换，不能直接写入驱动。setting `0x66` 同时保存模式与设备，因此修改任一项都必须带上另一项整体提交。启动程序和进入高级设置页时会以驱动状态同步三项 UI；写入失败会回滚对应控件。

缩放模式覆盖 setting `0x67` 始终由用户独立控制，游戏启动、游戏退出和 ValStretch 退出均不自动修改。原有 cfg/ini 路线手动或自动应用拉伸时，核心先通过 NVAPI 将每个显示目标设为 GPU 全屏；随后会尽力把 advanced scaling setting `0x66` 同步为“全屏幕 + GPU”。NVAPI 核心成功后，`0x66` 同步失败只作为可操作警告，不会把已完成的核心缩放报告为整体失败。高级设置中选择的其他模式或设备会立即同步到 NVIDIA 驱动，但该路线下一次应用拉伸仍会尝试重新同步为“全屏幕 + GPU”。

禁用 Monitor 路线的手动与自动流程都不调用 NVIDIA scaling API，不读写 `0x66`，也不读写 `0x67`。Monitor 自动周期只拥有 Monitor devnode 和桌面显示模式，恢复时不提交 NVIDIA 设置。

## 设置文件

用户设置保存到：

```text
%APPDATA%\valstretch\settings.json
```

`0.5.x` 使用 `schema_version = 1` 的完整严格 schema：只在文件不存在时使用内置默认值；文件存在时，缺失字段、未知字段、旧 schema、损坏 JSON 或非法值都会被拒绝，不做字段补齐、迁移或兼容改写。常规启动会在原生 Windows 对话框中显示文件路径和完整原因，只有用户明确确认后才把原文件隔离为同目录的 `.invalid-*` 诊断副本，并原子创建全新默认文件。

`resolution_route` 决定分辨率实现路线：`0` 为原有 cfg/ini + 已有桌面模式路线，`1` 为禁用设备管理器中全部 present Monitor + NVIDIA/AMD 驱动模式管理路线，并且是当前默认值。两条路线并列存在，不互相 fallback；路线 1 同时允许 `mode = 0` 自动视图和 `mode = 1` 手动视图。

路线 1 自动模式还保存：

```text
monitor_auto_target_mode_id  # 用户明确选择的稳定驱动模式 ID
monitor_auto_guide_delay_ms  # 1280x882 稳定后的停留时间，默认 3000ms，范围 100..=30000ms
monitor_auto_region          # 历史兼容字段；自动路线不再读取
```

旧开发版写入的 `borderless_window` 或任何不属于当前 schema 的字段都会使整个文件被拒绝，不会被删除后回写。`monitor_auto_region` 为严格 schema 中保留的历史字段，只允许 `0` 或 `1`，不参与自动路线判定，保存时重置为 `0`。目标 ID 不从旧宽高或现有同尺寸模式推断；引导停留时间必须显式存在且合法。路线 1 自动模式若缺少自动视图或目标 ID会直接报配置校验错误；不再要求存在区服配置路径，缺少路径、识别证据冲突或配置修复失败会给出警告并允许自动周期继续。

开机自启动由 `launch_at_startup` 和 `startup_minimized_to_tray` 控制，唯一实现集中在 `src/autostart.rs`。它生成 `ValStretch` 或 `ValStretch (Admin)` 的登录触发计划任务，使用当前 Windows 用户的交互式令牌；普通进程创建 `LeastPrivilege` 任务，已提升进程创建 `HighestAvailable` 任务。静默启动通过任务参数 `/silent` 传递。任务以 UTF-16 XML 注册到任务计划程序，创建后查询确认存在；切换权限级别时删除旧任务。成功迁移后清理旧 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ValStretch` 值和对应 StartupApproved 标记。exe 位于临时目录时拒绝启用，用户必须先完整解压到固定目录。

用户开关提交时先同步计划任务，成功后再保存 `settings.json`；任务操作失败会恢复 UI 开关并保留此前设置。启动时无论开关状态都会同步一次，以便清理旧 Run 项或移除关闭的任务；同步失败只影响下次登录，不会终止当前 ValStretch 会话。Windows 登录早期 Explorer 尚未接受托盘图标时，托盘线程会在有限窗口内重试；最终失败会显示原生启动错误，而不是静默退出。

持久化恢复与路线 1 使用七个互不替代的状态文件：

```text
%APPDATA%\valstretch\legacy-route-transaction.json
%APPDATA%\valstretch\monitor-disable-transaction.json
%APPDATA%\valstretch\monitor-disable-auto-transaction.json
%APPDATA%\valstretch\custom-mode-registry.json
%APPDATA%\valstretch\driver-mode-order.json
%APPDATA%\valstretch\driver-mode-hotkeys.json
%APPDATA%\valstretch\manual-display-state.json
```

`legacy-route-transaction.json` 只服务旧 cfg/ini 自动周期，保存事务 ID、阶段、精确 `GameUserSettings.ini` 绝对路径和原始桌面分辨率；不复制 ini 内容，也不改变 `.valbak` 保留最早原文的规则。`monitor-disable-transaction.json` 只服务手动 Monitor 路线并保存原设备状态。`monitor-disable-auto-transaction.json` 只服务自动周期，保存事务 ID、游戏 PID、阶段、Monitor 状态、完整原始显示快照以及精确引导/目标模式；严格禁止包含任何 VALORANT INI 路径、内容或备份。自动 Monitor journal 与手动 Monitor journal、`manual-display-state.json` 互斥。当前进程正常持有的 `Active` 手动 Monitor journal 可与 `manual-display-state.json` 共存，应用模式时必须核对事务 ID；没有匹配活动 handle 的遗留 journal 会阻止切换。三种 watchdog 都通过 `src/recovery.rs` 复用当前主程序、事务 ID 校验、同目录 ready 文件和父进程等待逻辑，最多等待 15 秒完成冷启动握手；未就绪时严格中止事务，不会在缺少恢复进程时继续。旧 cfg watchdog 按“恢复精确 ini 列表，再恢复原桌面分辨率”执行；自动 Monitor watchdog 按“逆序启用 Monitor，再恢复完整桌面模式”执行。

`custom-mode-registry.json` 登记 ValStretch 创建模式的精确身份，以及用户通过 ValStretch 添加并复用的 Windows/PC 已有模式引用；前者用于所有权和精确删除，后者只控制目录展示与精确模式切换。登记项的显示源匹配优先使用 Monitor 设备接口路径（物理显示器身份，跨禁用/启用循环稳定），任一侧路径为空时才回退 GDI 显示编号——Monitor 自动路线每局游戏都会禁用再启用显示器并使 Windows 重新分配 GDI 编号，只按 GDI 名匹配会让已登记模式在下一次启动后从列表中消失。`driver-mode-order.json` 只保存当前列表的稳定模式 ID 顺序，不参与所有权判断；新模式不在已保存顺序中，因此在默认创建顺序内自动置顶。`driver-mode-hotkeys.json` 使用严格 schema v2 保存稳定模式 ID 与规范化按键组合，拒绝未知字段、未知 schema、空或重复模式 ID 以及重复快捷键。对 Windows/PC 已有模式点击“从列表移除”只注销这条引用，不会删除显卡驱动或 Windows 中的实际模式，同时会清除该模式的快捷键。`manual-display-state.json` 只保存首次手动桌面模式切换前的完整快照；只有按完整快照显式恢复成功后才删除。长期 JSON 均经统一的同目录临时文件、`sync_all` 与写穿透原子替换保存；Monitor journal 保留各自的事务重试语义。应用不提供把当前桌面模式重设为恢复基准或直接清除快照的入口。

## 注意事项

- 本工具针对 Windows。
- 发布包不要附带开发文档或内部说明。
- 默认不公开源码，不在 README 中暴露内部结构和实现细节。
- README 面向普通用户，技术细节统一放在 `docs/`。
