# 模块参考

## 1. 使用方式

本页用于从职责定位源码。公开 API 名称是理解模块边界的入口，不是完整 API 文档；精确参数、错误和平台条件以源码为准。

## 2. 应用入口与公共库

### `src/lib.rs`

职责：

- 声明 library crate `vs` 的模块边界。
- 将可被 GUI 和测试使用的核心模块公开。
- 通过 `#[cfg(windows)]` 隔离厂商 FFI。
- 包含 UI/桥接契约测试。

改动注意：新增核心模块后需要在此导出；若 UI 结构承担事务安全或渲染不变量，应补契约测试，而不是只靠人工记忆。

### `src/main.rs`

职责：

- GUI composition root 和 Slint callback 注册。
- 单实例、软件 renderer、字体、永久无边框窗口和窗口图标。
- 设置加载/保存及 UI 同步；启动设置的所有权由 `AppController` 承担。
- 编排传统自动、Monitor 自动和手动 Monitor；句柄槽位的所有权由 `AppRuntime` 承担。
- 驱动模式后台任务、快捷键运行时和托盘。
- Toast HWND 定位、DPI 尺寸和显示时长。
- 性能优化的后台查询、应用、失败状态合并，以及 `selected` / `active` 两层 UI 状态同步。
- 文件夹选择 helper、启动项和外部 URL。
- 日志格式化与 UI 事件分发。

关键入口：

- `main()`：启动和顶层编排。
- `set_auto_mode()`：按路线启动/停止正确的自动状态机。
- `handle_event()`：传统监控事件到 UI。
- `handle_monitor_auto_event()`：Monitor 自动事件到 UI。
- `current_settings()`：从 UI 组装完整 `Settings`。
- `persist_settings()`：校验、保存并同步外部系统状态。
- `load_settings_with_recovery()` / `load_hotkeys_with_recovery()`：严格加载；用户确认后隔离无效文件并创建全新默认文件。
- `autostart::synchronize()`：同步并查询验证当前用户的 Windows 登录计划任务，并清理旧版 HKCU Run 启动项。
- `quit_application()`：正常退出和恢复编排。

改动注意：后台线程必须通过 Slint event loop 更新 UI；面向用户的底层错误要在这里映射成一致的 i18n 引导文案。

### `src/app_controller.rs` / `src/app_runtime.rs` / `src/slint_adapter.rs`

- `AppController`：持有启动时完整加载的 `Settings`，不持有 UI 或后台线程。
- `AppRuntime`：集中持有两条自动路线与手动 Monitor 的运行时槽位，并统一暴露停止/完成语义。
- `SlintAdapter`：只绑定图标字体、版本和 Toast 主题等窗口属性，不承载设置持久化或 Monitor 调度。

这三个模块属于 binary crate 的私有边界；可跨平台测试的业务规则仍应放在 `vs` library 中。

### `src/bin/display-probe.rs`

职责：调用 `display_target::probe_active_display_targets()`，以 JSON 输出活动 CCD 路径、Monitor PnP、GDI source、adapter 和厂商映射。

性质：只读诊断工具，不修改设备、模式或驱动状态，也不是主程序运行时依赖。

## 3. VALORANT 配置与进程

### `src/config.rs`

职责：

- 从用户选择的根目录推导候选 `Saved\Config`。
- 自动发现国服/国际服根目录。
- 按 `GameRegion` 定位生效 INI。
- 管理 `.valbak`。
- 传统路线幂等改写。
- Monitor 自动路线检查、精确修复和多文件内存回滚。

主要类型：

- `ResolutionConfig`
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
- `backup_path()` / `create_backup()` / `restore_backup()`
- `apply_to_file()` / `apply_with_backup()` / `apply_stretched()`

传统改写使用 `.valbak`，目前会改全文件首个同名键，并无按节隔离保证。Monitor 自动改写则定位 ShooterGame 节，清理 Engine 节的三个历史键；国服顶层同步文件不能替代缺失的账户快照。自动状态机关闭「允许修改 cfg」时不调用修正，开启时失败也不阻断显示事务。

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

快照包含的不只是宽高，还包括设备名、色深、刷新率、flags、方向、坐标及 fixed output 等字段。恢复不允许退化成 `set_resolution(width, height)`。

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

### `src/monitor.rs`

职责：传统 cfg 自动模式后台线程。

主要类型：

- `MonitorConfig`
- `MonitorEvent`
- `Monitor`

内部流程：`run_loop()` 一次定位并保存本局精确 INI 列表，`apply_all()` 使用该列表备份/改写并切换分辨率，正常退出和即时补偿通过 `legacy_route_recovery::restore_components_with()` 尽力恢复全部文件并始终恢复桌面分辨率。

关键约束：`Drop` 会停止并 join；恢复任何 INI 失败时仍必须尝试剩余 INI 和桌面分辨率。

### `src/legacy_route_recovery.rs` / `src/recovery.rs`

- `legacy_route_recovery.rs`：持久化旧 cfg/ini 自动事务的目标文件、已尝试文件、原始桌面分辨率与阶段；启动和 watchdog 恢复只处理精确记录对象。
- `recovery.rs`：三种系统事务共用的严格 journal 读写、事务 ID、条件重试原子替换和 watchdog 冷启动握手。

旧 cfg/ini 的正常退出、即时补偿和崩溃恢复复用同一个组件恢复聚合器；任何文件报错都不能阻止其他文件和桌面恢复。各步骤均未报错才清理 journal。注意 `restore_backup()` 在备份不存在时返回 `Ok(false)`；自动调用方没有把它作为错误，因此清理记录不证明每份 INI 都实际从备份写回。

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

职责：路线 1 手动 Monitor 事务。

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

### `src/monitor_disable_auto.rs`

职责：路线 1 自动模式的多源进程区服判定、可选配置协作、窗口门禁、Monitor/显示事务、journal 和 watchdog。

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
- `run_recovery_watchdog()`

内部关键边界：

- `prepare_session()`：开启前检查权限、冲突事务和模式，捕获目标显示器的物理身份；不检查游戏 INI。
- `run_loop()`：按 PID 运行状态机；仅允许改 cfg 时才检查或修正，模式与物理显示源复检失败则停止监控。
- `begin_cycle()`：创建单局 journal 并应用外部状态。
- `apply_external_state()`：阶段化 Monitor/引导/目标切换。
- `restore_external_state()`：设备和桌面尽力恢复。
- `set_monitor_enabled_during_auto()`：仅在 `Active` 阶段切换快照内仍 present 的设备，不修改恢复目标。
- `reassert_monitor_auto_config_after_exit_with_targets()`：确认本局退出、显示恢复成功且无其他游戏 PID 时，按本局区服、目录和配置目标尽力重写；默认组合有同名无后缀入口。

`monitor-disable-auto-transaction.json` 为 schema `2`。`monitor_disable_auto/source.rs` 的 `DisplaySource` 捕获接口路径及实例 ID，恢复时按两者唯一解析当前 GDI 名，不依赖模式 registry。旧记录不补齐、不迁移；应保留记录，让生成它的版本先完成恢复。

## 6. 驱动模式

### `src/driver_modes.rs`

职责：NVIDIA/AMD 和 Windows 既有模式的统一主显示目录。

主要类型：

- `GpuVendor`
- `DriverDisplayTarget`
- `CustomModeRequest`
- `CustomModeDescriptor`
- `DriverModeCatalog`
- `ResolvedDriverMode`
- `CreateModesResult`
- `DeleteModeOutcome` / `DeleteModeResult`

主要入口：

- `enumerate_primary_modes()`
- `resolve_primary_mode_for_auto()`
- `ensure_monitor_auto_guide_mode()`
- `save_primary_mode_order()`
- `create_primary_modes()`
- `ensure_primary_mode_published()`
- `delete_primary_mode()`

持久化：

- `custom-mode-registry.json`
- `driver-mode-order.json`

`RegistryTarget::same_display_source()` 先比 GPU 厂商，再优先比双方非空的物理 Monitor 路径；任一侧无路径才比 GDI 名。这条匹配规则不是创建凭据：新增或登记必须取得非空物理路径。`stable_mode_id()` 则对 `ModeIdentity` 计算哈希，不含 GDI 名或物理路径。

私有子模块按职责分层：

- `driver_modes/catalog.rs`：枚举入口，转给父模块 `enumerate_primary_modes_impl()` 打开会话、组装目录。
- `driver_modes/store.rs`：调用父模块的 `validate_registry()` / `validate_mode_order()`，通过 `atomic_file` 原子保存。
- `driver_modes/provisioning.rs`：创建、发布和删除工作流入口；后端补偿仍由父模块统一维护。

### `src/custom_resolution.rs`

职责：NVIDIA custom timing 的创建、发布、枚举和精确删除。

主要类型与入口：

- `CustomResolutionSpec`
- `CustomModeFingerprint`
- `enumerate_custom_modes()`
- `prepare_custom_mode()`
- `create_and_apply_custom_mode()`
- `create_and_apply_prepared_custom_mode()`
- `publish_existing_custom_mode()`
- `delete_custom_mode()` / `delete_custom_mode_if_present()`

创建优先使用控制面板 CT 接口计算、测试并保存 timing，通过 unsupported-resolution cache 发布 Windows 模式。当前 `prepare_backend()` 对 **CT 会话打开失败**记录警告后改走公开 NVAPI；已打开 CT 后的 timing 计算失败则直接返回错误。这是现有分支，不应扩展为吞掉驱动错误的通用 fallback。Windows 未验证发布时，CT 分支尝试清理本次保存项并报错；公开 NVAPI 分支可保留 catalog 和登记，明确标记未发布，引导用户在 NVIDIA 控制面板测试、保存后刷新。

### `src/amd_adl.rs`

职责：AMD ADL2 timing override：显示映射、枚举、完整 timing 生成、创建、删除和写后复查。

这是 Windows 下的 crate 内部模块。生产代码写后在同一 ADL context 中重新枚举；跨 context 的持久化检查属于默认忽略的硬件测试。`driver_modes` 在 ADL 创建复查成功后即设置 `windows_published=true`，没有在该分支另做 Windows 模式验证。入列表不是 Windows 一定能切换的证明。不要添加 `ADL2_Flush_Driver_Data` 成功 fallback。

### `src/nvapi.rs`

职责：动态加载 `nvapi64.dll`、初始化 NVAPI、查询 interface 并在 `Drop` 中卸载 NVAPI。此模块和 `scaling.rs` 的全屏缩放入口都按 DLL 名调用 `LoadLibraryA`，不是固定 System32 绝对路径。

### `src/nvcpl.rs`

职责：`nvcpl.dll`（NVIDIA 控制面板 API）的唯一定位、加载与符号绑定入口，统一提供业务模块需要的 DLL 生命周期和错误分类。`scaling.rs` 与 `custom_resolution.rs` 共用它。

`nvcpl.dll` 不是 NVIDIA App 独有组件，按固定顺序探测四处，重复路径只探测一次：

```text
1. %ProgramFiles%\NVIDIA Corporation\NVIDIA App\NvCpl\nvcpl.dll   (NVIDIA App)
2. %ProgramFiles%\NVIDIA Corporation\Control Panel Client\nvcpl.dll (NVIDIA 控制面板)
3. HKLM\SOFTWARE\NVIDIA Corporation\Global\NvCplApi\Path + \nvcpl.dll (驱动注册表登记目录)
4. %SystemRoot%\System32\nvcpl.dll                                 (Windows 系统目录)
```

生产入口是 `NvCplLibrary::load_first_usable()`。缩放、CT timing 和缓存发布各自声明所需导出，候选需经 `LoadLibraryExW(LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)`、绑定和 `NvCplApiInit` 全部成功才会被选中。注册表键缺失只表示继续探测。`NvCplLibrary::load()` 仅在 `#[cfg(test)]` 下编译，只验证能加载 DLL，不能证明任何生产能力可用。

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
- `DriverModeHotkeyStore`
- `format_hotkey()`
- `driver_mode_hotkeys_path()`
- `load()` / `save()`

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
- `ScalingReport`

主要入口：

- NVIDIA 设置读取/写入和 override 读写 API。
- AMD 设置读取/写入 API。
- `apply_fullscreen_scaling()`：传统应用流程的非致命全屏缩放尝试。

关键约束：NVIDIA setting `0x66` 的 advanced scaling 和 `0x67` 的 override 独立；拉伸应用通过 NVAPI 先设置每个显示目标的 GPU 全屏，再尽力同步 `0x66` 的 method/device；`0x66` 同步失败只产生警告，不改变 NVAPI 核心成功结果，也不改变 `0x67`。

### `src/amd_adlx.rs`

职责：AMD ADLX 动态接口，提供 scaling mode、GPU scaling、integer scaling 和 HDCP 的读写。上层通过 `scaling.rs` 访问。

## 9. 性能、设置、灵敏度、i18n 与日志

### `src/sensitivity.rs`

职责：为高级设置提供与 UI 无关的灵敏度输入处理、换算和结果格式化。

主要类型与入口：

- `SensitivityConversion`：`16:9 -> 4:3`、CS2 -> VALORANT、VALORANT -> CS2。
- `SensitivityConversion::from_index()`：把 Slint 选项索引严格映射到换算类型，非法索引返回 `None`。
- `convert()`：`16:9 -> 4:3` 使用 `0.75`；游戏间换算使用 `CS2_YAW=0.022` 与 `VALORANT_YAW=0.07` 的比值或倒数。
- `sanitize_input()`：只保留 ASCII 数字和第一个小数点。
- `format_result()`：拒绝非有限值，最多显示三位小数并去掉末尾零。

改动注意：UI 中 `x 0.75`、`x 0.314286`、`x 3.181818` 只是帮助用户理解的标签；实际计算必须继续调用本模块，不能解析或复用这些显示字符串。比例、模式顺序、精度变化要同步单测、Slint 契约测试和用户知识库。

### `src/performance.rs`

职责：查询、即时应用并复检 Windows 游戏模式、控制器启动 Game Bar、Game DVR/后台捕获和活动电源计划。

主要类型与入口：

- `PerformanceOption`：四个可即时同步的性能开关项目。
- `PerformanceStatus`：Windows 当前实际状态。
- `query_status()`：读取全部系统状态，不读取持久化快照。
- `set_option(option, enabled)`：即时写入单个项目的目标值并精确复检；其他项目不修改，失败不回滚。

改动注意：性能模块不保存原值、不提供恢复或清空事务。部分写入失败时保留已成功写入的系统状态，重新查询并提供与根因一致的重试引导。完整合同见 [Windows 性能优化子系统](12-performance-optimization.md)。

### `src/settings.rs`

职责：显式版本的完整严格 JSON schema、默认值、缺失/未知/旧 schema 拒绝、跨字段校验和原子保存。

主要类型与入口：

- `Settings`
- `SettingsValidationError`
- `Settings::load()`
- `Settings::validate()`
- `Settings::save()`

新增字段必须同步 `Settings`、`Default`、校验、UI 属性、`main.rs::current_settings()` 和完整严格加载测试；不添加补字段或旧 schema 迁移分支。

### `src/i18n.rs`

职责：使用 `build.rs` 从七份 TOML 生成的静态排序表，按 dotted-path key 二分查询；生产运行时不解析 TOML、不构造 map。

主要类型与入口：

- `Language`
- `t(language, key)`
- `tr(language, key, args)`
- `option_list(language, keys)`

缺 key 直接 panic，不 fallback；测试会校验语言 key 和 `{0}` 等占位符集合。

### `src/runtime_log.rs`

职责：将 `env_logger` 输出保留在标准日志通道，把全部启用的记录追加持久化到 `%APPDATA%\valstretch\valstretch.log`，并把应用自身 target 的记录镜像到线程安全 UI 缓冲区。

主要类型与入口：

- `UI_MIRROR_TARGET`
- `RuntimeLogEntry`
- `RuntimeLogBuffer::drain()`
- `init()`

日志文件按大小轮转为 `.1`、`.2`、`.3`，每行写入后立即 flush；日志目录创建或文件打开失败会阻止启动并显示准确路径与权限处理步骤。

UI 使用定时器 drain，避免从日志线程直接触碰 Slint。

## 10. Slint 文件

### `ui/app-window.slint`

主窗口真相来源，包含：

- 自动/手动主页。
- 路线选择和高级设置。
- Windows 性能优化二级页面。
- 永久无边框的应用内标题栏、拖动区和窗口控制。
- 三种鼠标灵敏度换算及解释 Tips。
- 驱动模式管理、排序、快捷键弹窗。
- Monitor 自动状态。
- 关于、捐赠和免责声明。
- 唯一窗口级 Tips overlay。
- `ToastWindow`。

### `ui/components.slint`

共享控件，包括按钮、选择器、输入、开关、Tips 触发器与 `TipsOverlayState`。Tips 触发器只发布窗口坐标和内容，不在局部层级绘制卡片。

### `ui/theme.slint`

主题颜色、尺寸等全局常量。修改颜色时需检查明暗主题、禁用/hover/pressed 状态和软件 renderer 输出。

## 11. 按任务定位文件

| 任务 | 首要文件 | 同步检查 |
|---|---|---|
| 改传统 INI 字段 | `config.rs` | `monitor.rs`、config tests、技术文档 |
| 改 Monitor 自动字段 | `config.rs` | `monitor_disable_auto.rs`、七语言错误文案 |
| 改区服识别 | `process.rs` | `config.rs`、两种自动状态机测试 |
| 改显示模式验证 | `display.rs` | `driver_modes.rs`、`manual_display_state.rs`、自动 journal |
| 改 Monitor 启停 | `monitor_device.rs` | 两个事务模块和 watchdog 测试 |
| 改 NVIDIA 模式创建 | `custom_resolution.rs` | `nvcpl.rs`、`nvapi.rs`、`driver_modes.rs` |
| 改 AMD 模式创建 | `amd_adl.rs` | `display_target.rs`、`driver_modes.rs` |
| 改缩放设置 | `scaling.rs` | `amd_adlx.rs`、`main.rs` UI 回滚、settings |
| 改灵敏度换算 | `sensitivity.rs` | `main.rs` callback、`app-window.slint`、模块单测、用户知识库 |
| 改性能优化 | `performance.rs` | `main.rs`、`app-window.slint`、UI 契约、性能专题文档 |
| 改开机自启动 | `main.rs`、`autostart.rs` | schtasks、登录任务 XML、旧 Run 项迁移、i18n、用户排障 |
| 新增设置 | `settings.rs` | `main.rs`、Slint、i18n、测试 |
| 改 UI | `.slint` | `main.rs` callback、`lib.rs` 契约测试 |
| 改托盘/快捷键 | `tray_win.rs` | `driver_mode_hotkeys.rs`、`main.rs` |
| 改发布产物 | `release.cmd` | Cargo profiles、release workflow、技术文档 |
