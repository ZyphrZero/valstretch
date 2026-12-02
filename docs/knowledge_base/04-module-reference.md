# 模块参考

## 1. 使用方式

本页用于从职责定位源码。公开 API 名称是理解模块边界的入口，不是完整 API 文档；精确参数、错误和平台条件以源码为准。

## 2. 应用入口与公共库

### `src/lib.rs` / `src/ui_contract_tests.rs`

职责：

- `src/lib.rs` 声明 library crate `vs` 的公开模块边界，并通过 `#[cfg(windows)]` 隔离厂商 FFI。
- `src/ui_contract_tests.rs` 以 `include_str!` 锁定关键 UI 与桥接契约。

改动注意：新增核心模块后需要在此导出；若 UI 结构承担事务安全或渲染不变量，应补契约测试，而不是只靠人工记忆。

### `src/main.rs` 与 `src/app/`

`src/main.rs` 作为二进制薄入口调用 `app::run()`；GUI 编排按职责拆分为 `src/app/` 下的 9 个运行模块与 1 个测试模块：

- `src/app/mod.rs`：`run()` 顶层启动编排、`AppRuntime`（自动/手动 Monitor 槽位与托盘句柄，带显式 `shutdown()` 及 `Drop` 清理）、`PendingValueUpdate<T>`、Toast 状态通知与运行日志镜像。
- `src/app/startup.rs`：CLI helper / watchdog / 诊断导出参数分发、单实例互斥量与唤醒、`load_settings_with_recovery()` / `load_hotkeys_with_recovery()`、按需 UAC 提权确认以及启动期自动/手动待恢复事务处理。
- `src/app/window.rs`：Slint `software` 渲染后端、内嵌字体与 CJK 回落、`UiAnimationPreferenceHandler`、永久无边框拖拽与 `WM_NCHITTEST` 边缘缩放、单截图主题淡化及目录选择/打开。
- `src/app/toast.rs`：独立 `VS-Toast` 通知窗口 DPI 定位、`NOACTIVATE + TOOLWINDOW` 样式与悬停暂停倒计时。
- `src/app/tray.rs`：托盘事件轮询、语言与自动开关菜单同步、显隐与统一关闭/退出（`request_close()` / `quit_application()`）。
- `src/app/driver_panel.rs`：驱动模式目录刷新、预设与自定义批量创建、拖拽排序、删除、手动模式切换、原桌面恢复，以及 Monitor 设备面板 1200ms 轮询与逐设备控制。
- `src/app/hotkeys.rs`：按键录入映射、冲突检查与事务性热键注册/回滚。
- `src/app/auto_bridge.rs`：`set_auto_mode()`、`handle_monitor_auto_event()`、自动页联合刷新与区服配置路径同步。
- `src/app/settings_panel.rs`：`apply_initial_settings()`、`current_settings()`、`persist_settings()`、NVIDIA/AMD 缩放回调、Windows 性能优化后台回调、目录检测、诊断导出、自启动同步、外链与灵敏度换算。
- `src/app/tests.rs`：`valstretch` 二进制单元测试集合。

改动注意：后台线程必须通过 Slint event loop 更新 UI；面向用户的底层错误要映射成一致的 i18n 引导文案；可跨平台测试的业务规则应下沉到 `vs` library。

### `src/bin/display-probe.rs`

职责：调用 `display_target::probe_active_display_targets()`，以 JSON 输出活动 CCD 路径、Monitor PnP、GDI source、adapter 和厂商映射。

性质：只读诊断工具，不修改设备、模式或驱动状态，也不是主程序运行时依赖。

## 3. VALORANT 配置与进程

### `src/config.rs`

职责：

- 从用户选择的根目录推导候选 `Saved\Config`。
- 自动发现国服/国际服根目录。
- 按 `GameRegion` 定位生效 INI。
- 自动模式配置检查、精确修复和多文件内存回滚。

主要类型：

- `DiscoveredInstallRoots`
- `MonitorAutoConfigStatus`
- `MonitorAutoContentIssue`
- `MonitorAutoConfigReport`

主要入口：

- `config_dir()` / `config_dirs()`
- `discover_install_roots()` / `discover_cn_install_root()` / `discover_intl_install_root()`
- `find_ini_files(root, region)`
- `inspect_monitor_auto_config_with_targets()` / `monitor_auto_content_issues_with_targets()`：按所选窗口模式、填充目标检查。
- `repair_monitor_auto_content_with_targets()` / `repair_monitor_auto_config_files_with_targets()`：内容修正与多文件写入；无 `_with_targets` 的对应入口使用默认组合 `1, true`。

自动模式改写只定位 `[/Script/ShooterGame.ShooterGameUserSettings]` 节中的三个协作键，并清除 `[/Script/Engine.GameUserSettings]` 中可能残留的同名冲突键；国服顶层同步文件不能替代缺失的账户快照。自动状态机关闭「允许修改 cfg」时不调用修正，开启时失败也不阻断显示事务。

### `src/process.rs`

职责：

- 枚举 `VALORANT-Win64-Shipping.exe`。
- 保留复用的 `sysinfo::System` 减少轮询开销。
- 从支持的进程路径提取 `live_root`，结合路径、父进程、签名和活动连接反向 DNS 等证据判定 `GameRegion`；未知或冲突不猜测。
- 针对精确 PID 等待游戏窗口 ready 或指定客户区尺寸。
- 尝试调用 `DwmFlush` 同步桌面合成；`DWM_E_COMPOSITIONDISABLED (0x80263001)` 只记录警告，其他错误保留为失败。

主要类型与入口：

- `GameRegion::{Cn, Intl}`
- `ValorantProcess`：PID、可用的进程路径、`live_root`、可选区服及 `region_detection` 证据。
- `ProcessWatcher`
- `ProcessWindowState`
- `wait_for_process_window_ready()`
- `wait_for_process_window_mode()`
- `flush_desktop_composition()`

关键约束：不能单凭未知路径推断区服，但其他有效证据可参与判定；窗口稳定要求连续样本，而不是单次命中。

## 4. 显示模式与身份

### `src/display.rs`

职责：

- 枚举 Windows/GDI 显示模式。
- 获取当前主显示或指定 GDI 设备的模式。
- 通过 `ChangeDisplaySettingsExW` 测试、应用和回读模式。
- 捕获并恢复完整 `DisplayModeSnapshot`。

主要类型：

- `AvailableDisplayMode`
- `DisplayModeSnapshot`

快照包含的不只是宽高，还包括设备名、色深、刷新率、flags、方向、坐标及 fixed output 等字段。

### `src/display_target.rs`

职责：建立 Windows 活动显示路径的只读身份图：

```text
CCD adapter LUID/source/target
  <-> GDI device name
  <-> Monitor device path / PnP instance
  <-> display adapter identity
  <-> NVIDIA display ID 或 AMD display source
```

主要类型与入口：

- `RationalRefreshRate`
- `MonitorDeviceIdentity`
- `DisplayAdapterIdentity`
- `ProbeMapping<T>`
- `DisplayTargetProbe`
- `probe_active_display_targets()`
- `require_amd_display_source()`

关键约束：映射不唯一或厂商身份不匹配时明确失败；不能按数组第一项选择。

### `src/manual_display_state.rs`

职责：

- 保存第一次手动模式切换前的完整桌面快照。
- 后续切换保持同一恢复基准。
- 校验手动 Monitor journal 与当前活动 transaction ID。
- 切换失败时尝试回滚；回滚或显式恢复成功后清理状态文件。

入口：

- `load_saved_original()`
- `switch_primary_mode()`
- `restore_saved_original()`

关键约束：成功切换后，无倒计时或肉眼可见性确认；应用退出和 Monitor 恢复也不自动恢复手动桌面快照。

## 5. 自动流程与 Monitor 事务

### `src/recovery.rs`

职责：手动与自动 Monitor 事务共用的严格 journal 读写、事务 ID、条件重试原子替换和 watchdog 冷启动握手。

### `src/monitor_device.rs`

职责：Monitor devnode 的低层枚举和状态切换。

主要类型与入口：

- `MonitorDeviceState`
- `query_monitor_state()`
- `enumerate_present_monitors()`
- `process_is_elevated()`
- `disable_monitor()`
- `enable_monitor()`

操作对象是 Monitor device class，不是 Display Adapter。启用/禁用后会等待状态达到预期或超时。

### `src/monitor_disable_route.rs`

职责：手动 Monitor 设备事务。

主要类型与入口：

- `MonitorDisablePhase`
- `MonitorDisableJournal`
- `ActiveMonitorDisableRoute`
- `journal_path()`
- `load_pending_journal()`
- `disable_all_monitors()` / `set_monitor_enabled()`
- `restore_pending_transaction()`
- `run_recovery_watchdog()`

Journal schema 当前为 `3`，文件名为 `monitor-disable-transaction.json`。批量禁用前记录全部 present 设备，只禁用 started 设备。手动逐台切换时，`ActiveMonitorDisableRoute::set_monitor_enabled()` 先将用户选择写为该设备的恢复目标。`restore()`、`Drop` 和 watchdog 都按记录核对设备，不恢复桌面模式。

### `src/monitor_disable_auto.rs` 与 `src/monitor_disable_auto/`

职责：自动模式状态机、多源进程区服判定、可选配置协作、窗口门禁、Active 期观测、Monitor/显示事务、schema 2 journal 和 watchdog。

子模块分层：

- `monitor_disable_auto.rs`：状态机主循环、`MonitorDisableAuto` 句柄与事件定义。
- `monitor_disable_auto/cfg_sync.rs`：进程区服筛选、配置检查修复与游戏退出后重申。
- `monitor_disable_auto/observation.rs`：`Active` 阶段每秒只读桌面/窗口/前台采样。
- `monitor_disable_auto/source.rs`：`DisplaySource` 物理身份与 GDI 重解析。
- `monitor_disable_auto/transaction.rs`：schema 2 journal 持久化、外部状态应用/恢复与 watchdog。
- `monitor_disable_auto/tests.rs`：状态机与恢复事务单元测试。

主要类型：

- `MonitorAutoTransactionPhase`
- `MonitorDisableAutoJournal`
- `MonitorDisableAutoConfig`
- `MonitorDisableAutoPhase`
- `MonitorDisableAutoEvent`
- `MonitorDisableAuto`

主要入口：

- `MonitorDisableAuto::start()` / `stop()` / `is_finished()`
- `journal_path()` / `has_pending_transaction()` / `load_pending_journal()`
- `restore_pending_transaction()`
- `set_monitor_enabled_during_auto()`
- `run_recovery_watchdog()`

`monitor-disable-auto-transaction.json` 为 schema `2`。`monitor_disable_auto/source.rs` 的 `DisplaySource` 捕获接口路径及实例 ID，恢复时按两者唯一解析当前 GDI 名，不依赖模式 registry。旧记录不补齐、不迁移；应保留记录，让生成它的版本先完成恢复。

## 6. 驱动模式

### `src/driver_modes.rs` 与 `src/driver_modes/`

职责：NVIDIA/AMD 和 Windows 既有模式的统一主显示目录。

子模块分层：

- `driver_modes.rs`：模块门面与统一公开重导出。
- `driver_modes/types.rs`：公共类型（`GpuVendor`、`CustomModeDescriptor`、`DriverModeCatalog`、`CustomModeRequest` 等）与稳定 ID 计算。
- `driver_modes/store.rs`：`custom-mode-registry.json` 与 `driver-mode-order.json` 校验和原子持久化。
- `driver_modes/catalog.rs`：后端会话管理、启动重试、目录组装、活动模式匹配与顺序应用。
- `driver_modes/provisioning.rs`：预设/自定义批量创建、已有 Windows 模式登记、缓存补发、安全删除（区分已知后端、旧版自有记录与外部未知来源 NVIDIA 模式）与失败逆序补偿。
- `driver_modes/tests.rs`：目录、归属、排序与删除策略单元测试。

主要入口：

- `enumerate_primary_modes()` / `enumerate_primary_modes_after_startup()`
- `resolve_primary_mode_for_auto()`
- `ensure_monitor_auto_guide_mode()`
- `save_primary_mode_order()`
- `create_primary_modes()`
- `ensure_primary_mode_published()`
- `delete_primary_mode()`

`RegistryTarget::same_display_source()` 先比 GPU 厂商，再优先比双方非空的物理 Monitor 路径；任一侧无路径才比 GDI 名。新增或登记必须取得非空物理路径。`stable_mode_id()` 对 `ModeIdentity` 计算哈希，不含 GDI 名或物理路径。

### `src/custom_resolution.rs`

职责：NVIDIA custom timing 的创建、发布、枚举和精确删除。

主要类型与入口：

- `CustomResolutionSpec`
- `CustomModeFingerprint`
- `CtCalcRejected`
- `enumerate_custom_modes()`
- `prepare_custom_mode()`
- `create_and_apply_custom_mode()`
- `create_and_apply_prepared_custom_mode()`
- `publish_existing_custom_mode()`
- `delete_custom_mode()` / `delete_custom_mode_if_present()`

创建优先使用控制面板 CT 接口计算、测试并保存 timing，通过 unsupported-resolution cache 发布 Windows 模式。CT 会话打开失败记录警告后改走公开 NVAPI；已打开 CT 后的 timing 计算失败直接返回错误。Windows 未验证发布时，CT 分支尝试清理本次保存项并报错；公开 NVAPI 分支可保留 catalog 和登记，明确标记未发布，引导用户在 NVIDIA 控制面板测试、保存后刷新。

### `src/amd_adl.rs`

职责：AMD ADL2 timing override：显示映射、枚举、完整 timing 生成、创建、删除和写后复查。

这是 Windows 下的 crate 内部模块。生产代码写后在同一 ADL context 中重新枚举；跨 context 的持久化检查属于默认忽略的硬件测试。不要添加 `ADL2_Flush_Driver_Data` 成功 fallback。

### `src/nvapi.rs`

职责：动态加载 `nvapi64.dll`、初始化 NVAPI、查询 interface 并在 `Drop` 中卸载 NVAPI。

### `src/nvcpl.rs`

职责：`nvcpl.dll`（NVIDIA 控制面板 API）的唯一定位、加载与符号绑定入口，统一提供业务模块需要的 DLL 生命周期和错误分类。`scaling.rs` 与 `custom_resolution.rs` 共用它。

按固定顺序探测四处，重复路径只探测一次：

```text
1. %ProgramFiles%\NVIDIA Corporation\NVIDIA App\NvCpl\nvcpl.dll   (NVIDIA App)
2. %ProgramFiles%\NVIDIA Corporation\Control Panel Client\nvcpl.dll (NVIDIA 控制面板)
3. HKLM\SOFTWARE\NVIDIA Corporation\Global\NvCplApi\Path + \nvcpl.dll (驱动注册表登记目录)
4. %SystemRoot%\System32\nvcpl.dll                                 (Windows 系统目录)
```

生产入口是 `NvCplLibrary::load_first_usable()`。缩放、CT timing 和缓存发布各自声明所需导出，候选需经 `LoadLibraryExW(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)`、绑定和 `NvCplApiInit` 全部成功才会被选中。

错误合同：

- 每个候选的存在性与加载错误都保留，全部失败时合并上报所有候选路径和原因。
- 只有全部候选都属于“文件不存在 / `0x8007007E` / `0x80070485`”时才给安装引导（重装驱动并保留控制面板组件，或安装 NVIDIA App）。
- 其他失败（如 `0x80070005`）引导修复驱动/控制面板组件并检查安全软件，不得声称未安装 NVIDIA App。
- 一个候选位置都无法探测时，说明没有可探测的安装位置并要求恢复 `ProgramFiles` 后重新登录。
- 已加载的 DLL 缺少导出时，点明实际加载来源与路径，判定为组件版本过旧。

## 7. 驱动快捷键与托盘

### `src/driver_mode_hotkeys.rs`

职责：快捷键类型、规范化、校验、冲突检测和 JSON 持久化。

主要类型与入口：

- `HotkeyModifiers`
- `HotkeyKey`
- `DriverModeHotkeyBinding`
- `DriverModeHotkeys`
- `driver_mode_hotkeys_path()`
- `load_from_path()` / `save_to_path()`

文件 schema 当前为 `2`，文件名 `driver-mode-hotkeys.json`。

### `src/tray_win.rs`

职责：原生 Win32 托盘线程、菜单、事件转发和全局快捷键注册。

主要类型：

- `TrayEvent`
- `TrayHotkeyBinding`
- `HotkeyUpdateError`
- `TrayItem`
- `WinTray`

关键约束：`NOTIFYICONDATAW.cbSize` 必须显式设为结构体大小；托盘不依赖 `tray-icon` crate。快捷键集合替换失败时需提供可执行 rollback 信息。

## 8. 缩放

### `src/scaling.rs`

职责：NVIDIA 和 AMD 缩放设置的统一业务边界。

主要类型：

- `ScalingMethod`
- `ScalingDevice`
- `NvidiaScalingSettings`
- `ScalingVendor`
- `AmdScalingMethod`
- `AmdScalingSettings`

主要入口：

- `detect_primary_scaling_vendor()`
- NVIDIA 设置读写（`0x66`）和 override 读写（`0x67`）API。
- AMD 设置读写 API（缩放模式、GPU 缩放、整倍缩放、HDCP）。

关键约束：NVIDIA setting `0x66` 与 `0x67` 独立，均只在高级设置中由用户直接读写，写入失败回滚对应 UI 控件；拉伸与模式切换流程不改动驱动缩放设置。

### `src/amd_adlx.rs`

职责：AMD ADLX 动态接口，提供 scaling mode、GPU scaling、integer scaling 和 HDCP 的读写。上层通过 `scaling.rs` 访问。

## 9. 性能、设置、灵敏度、i18n、自启动与日志

### `src/sensitivity.rs`

职责：为高级设置提供与 UI 无关的灵敏度输入处理、换算和结果格式化。

主要类型与入口：

- `SensitivityConversion`：`16:9 -> 4:3`、CS2 -> VALORANT、VALORANT -> CS2。
- `SensitivityConversion::from_index()`：把 Slint 选项索引严格映射到换算类型，非法索引返回 `None`。
- `convert()`：`16:9 -> 4:3` 使用 `0.75`；游戏间换算使用 `CS2_YAW=0.022` 与 `VALORANT_YAW=0.07` 的比值或倒数。
- `sanitize_input()`：只保留 ASCII 数字和第一个小数点。
- `format_result()`：拒绝非有限值，最多显示三位小数并去掉末尾零。

### `src/performance.rs`

职责：查询、即时应用并复检 Windows 游戏模式、控制器启动 Game Bar、Game DVR/后台捕获和活动电源计划。

主要类型与入口：

- `PerformanceOption`：四个可即时同步的性能开关项目。
- `PerformanceStatus`：Windows 当前实际状态。
- `query_status()` / `set_option(option, enabled)`。

完整合同见 [Windows 性能优化子系统](12-performance-optimization.md)。

### `src/autostart.rs`

职责：管理当前用户的 Windows 登录计划任务（`ValStretch` / `ValStretch (Admin)`），按当前进程权限选择 `LeastPrivilege` 或 `HighestAvailable`，创建后查询验证，并在同步时清理旧版 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ValStretch` 注册表启动项。

### `src/settings.rs`

职责：`settings.json` 容错加载（缺失字段取默认、未知字段忽略，并将旧 `resolution_route: 0` 规范化为 `auto_mode = false`、将旧单槽 `config_root` 迁入当前空区服槽）、版本检查、跨字段校验和原子保存。

新增字段必须同步 `Settings`、`Default`、校验、UI 属性、`app/settings_panel.rs::current_settings()` 和加载/校验测试；不兼容结构变更才递增 schema 版本。

### `src/i18n.rs`

职责：使用 `build.rs` 从七份 TOML 生成的静态排序表，按 dotted-path key 二分查询；生产运行时不解析 TOML、不构造 map。缺 key 直接 panic，不 fallback。

### `src/runtime_log.rs`

职责：将 `env_logger` 输出保留在标准日志通道，把全部启用的记录追加持久化到 `%APPDATA%\valstretch\valstretch.log`（按 8MB 轮转为 `.1`、`.2`、`.3`），并把应用自身 target 的记录镜像到线程安全 UI 缓冲区。

## 10. Slint 文件

### `ui/app-window.slint`

主窗口真相来源，包含：

- 自动/手动主页与驱动模式管理、排序、快捷键弹窗。
- 高级设置与 Windows 性能优化二级页面。
- 永久无边框的应用内标题栏、拖动区和窗口控制。
- 三种鼠标灵敏度换算及解释 Tips。
- Monitor 自动状态与逐设备面板。
- 关于、捐赠和免责声明。
- 唯一窗口级 Tips overlay 与 `ToastWindow`。

### `ui/components.slint`

共享控件，包括按钮、选择器、输入、开关、Tips 触发器与 `TipsOverlayState`。Tips 触发器只发布窗口坐标和内容，不在局部层级绘制卡片。

### `ui/theme.slint`

主题颜色、圆角、字体与间距全局令牌。

## 11. 按任务定位文件

| 任务 | 首要文件 | 同步检查 |
|---|---|---|
| 改 Monitor 自动配置协作 | `config.rs` | `monitor_disable_auto/cfg_sync.rs`、七语言错误文案 |
| 改区服识别 | `process.rs` | `config.rs`、`monitor_disable_auto/cfg_sync.rs` |
| 改显示模式验证 | `display.rs` | `driver_modes/`、`manual_display_state.rs`、自动 journal |
| 改 Monitor 启停 | `monitor_device.rs` | `monitor_disable_route.rs`、`monitor_disable_auto/transaction.rs`、watchdog 测试 |
| 改 NVIDIA 模式创建 | `custom_resolution.rs` | `nvcpl.rs`、`nvapi.rs`、`driver_modes/` |
| 改 AMD 模式创建 | `amd_adl.rs` | `display_target.rs`、`driver_modes/` |
| 改缩放设置 | `scaling.rs` | `amd_adlx.rs`、`app/settings_panel.rs` UI 回滚、settings |
| 改灵敏度换算 | `sensitivity.rs` | `app/settings_panel.rs` callback、`app-window.slint`、模块单测、用户知识库 |
| 改性能优化 | `performance.rs` | `app/settings_panel.rs`、`app-window.slint`、UI 契约、性能专题文档 |
| 改开机自启动 | `app/settings_panel.rs`、`autostart.rs` | schtasks、登录任务 XML、i18n、用户排障 |
| 新增设置 | `settings.rs` | `app/settings_panel.rs`、Slint、i18n、测试 |
| 改 UI | `.slint` | `src/app/` callback、`ui_contract_tests.rs` 契约测试 |
| 改托盘/快捷键 | `tray_win.rs` | `driver_mode_hotkeys.rs`、`app/tray.rs`、`app/hotkeys.rs` |
| 改发布产物 | `release.cmd` | Cargo profiles、release workflow、技术文档 |
