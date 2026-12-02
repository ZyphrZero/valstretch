# 系统架构

## 1. 分层架构图

ValStretch 采用“界面声明 — 桌面应用编排 — 跨平台核心库 — Windows/驱动边界”四层架构：可独立测试的业务与状态机全部放在 `vs` library crate，窗口、托盘、通知、全局快捷键与 Slint 回调编排按职责拆分为 `valstretch` binary crate 下的 `src/app/` 模块树。

```mermaid
flowchart TB
    subgraph UI["界面层（Slint 1.19 软件渲染）"]
        SLINT["ui/app-window.slint\nui/components.slint · ui/theme.slint"]
        I18N_RES["assets/i18n/*.toml\n7 语言编译期静态表"]
    end

    subgraph BIN["应用编排层（valstretch binary）"]
        ENTRY["src/main.rs\n程序入口"]
        APP_MOD["src/app/mod.rs\n启动调度 · AppRuntime · 日志/通知"]
        APP_LIFE["startup.rs · window.rs\ntoast.rs · tray.rs"]
        APP_FEAT["driver_panel.rs · hotkeys.rs\nauto_bridge.rs · settings_panel.rs"]
        TRAY_WIN["src/tray_win.rs\n原生 Win32 托盘与全局热键"]
    end

    subgraph CORE["核心业务层（vs library crate）"]
        AUTO["monitor_disable_auto/\n状态机 · cfg_sync · observation · source · transaction"]
        MANUAL["monitor_disable_route.rs\nmanual_display_state.rs · recovery.rs"]
        MODES["driver_modes/\ntypes · store · catalog · provisioning"]
        CFG["config.rs · process.rs · settings.rs\ndriver_mode_hotkeys.rs · i18n.rs"]
        SYS["display.rs · display_target.rs · monitor_device.rs\nscaling.rs · performance.rs · autostart.rs · elevation.rs"]
        INFRA["app_paths.rs · atomic_file.rs · runtime_log.rs\nsensitivity.rs · diagnostics/"]
    end

    subgraph DRIVERS["Windows 与显卡驱动边界"]
        WIN["Win32 GDI / CCD / SetupAPI / DWM\nTask Scheduler / Power API / Registry"]
        NV["NVIDIA\nnvapi.rs · nvcpl.rs · custom_resolution.rs"]
        AMD["AMD\namd_adl.rs · amd_adlx.rs"]
    end

    SLINT --> APP_MOD
    I18N_RES -.编译期生成.-> CFG
    ENTRY --> APP_MOD
    APP_MOD --> APP_LIFE
    APP_MOD --> APP_FEAT
    APP_LIFE --> TRAY_WIN
    APP_LIFE --> AUTO
    APP_LIFE --> MANUAL
    APP_LIFE --> CFG
    APP_LIFE --> SYS
    APP_LIFE --> INFRA
    APP_FEAT --> TRAY_WIN
    APP_FEAT --> AUTO
    APP_FEAT --> MANUAL
    APP_FEAT --> MODES
    APP_FEAT --> CFG
    APP_FEAT --> SYS
    APP_FEAT --> INFRA
    APP_FEAT --> NV
    APP_MOD --> INFRA
    AUTO --> MODES
    AUTO --> CFG
    AUTO --> SYS
    AUTO --> MANUAL
    MANUAL --> MODES
    MANUAL --> SYS
    MODES --> SYS
    MODES --> NV
    MODES --> AMD
    SYS --> WIN
    SYS --> NV
    SYS --> AMD
```

依赖方向约束：

- `.slint` 不直接调用系统 API，只暴露属性与 callback。
- `src/app/` 负责把 UI 事件转换为核心库调用，并通过 `upgrade_in_event_loop` 把后台结果切回 Slint 事件循环。
- 核心库 `vs` 不依赖 Slint，非 Windows 平台仍可执行纯逻辑编译与测试。
- 厂商私有 ABI 封装在 `nvapi.rs`、`nvcpl.rs`、`custom_resolution.rs`、`amd_adl.rs`、`amd_adlx.rs` 和 `scaling.rs` 边界内。
- 平台相关代码用 `#[cfg(windows)]` 隔离，非 Windows 分支返回显式不支持错误，不做伪成功 fallback。

## 2. Crate 与模块边界

### `vs` library（[`src/lib.rs`](../../src/lib.rs)）

对外导出的模块：

```text
app_paths              %APPDATA%\valstretch 路径约束
atomic_file            同目录临时文件 + sync_all + 原子替换与隔离
autostart              Windows 登录计划任务（按权限区分运行级别）
config                 国服 / 国际服目录发现、生效 INI 定位与自动配置协作
custom_resolution      NVIDIA custom display 枚举、CT / NVAPI 创建与删除
diagnostics            结构化诊断事件、环境采集、分析与 ZIP 导出
display                Windows 桌面显示模式枚举、切换与精确恢复
display_target         只读 CCD / Monitor PnP / GPU 身份探针
driver_mode_hotkeys    全局快捷键模型、校验与严格持久化
driver_modes/          统一驱动模式目录（types / store / catalog / provisioning）
elevation              UAC 提权确认与 runas 管理员重启
i18n                   7 语言编译期静态表与参数插值
manual_display_state   手动模式切换前的原桌面模式快照与显式恢复
monitor_device         Monitor PnP devnode 枚举、启用与禁用
monitor_disable_auto/  自动拉伸状态机（cfg_sync / observation / source / transaction）
monitor_disable_route  手动 Monitor 禁用/恢复事务与 watchdog
performance            Windows 游戏模式、Game Bar、录制与电源计划即时读写
process                VALORANT 进程监控、窗口验证与多源区服判定
runtime_log            终端日志、轮转文件与 UI 日志镜像
scaling                NVIDIA (nvcpl) / AMD (ADLX) 显示缩放设置读写
sensitivity            16:9→4:3 与 CS2/VALORANT 双向灵敏度换算
settings               settings.json 严格校验与容错加载
```

内部隔离模块：

- `recovery`、`nvcpl` 为 crate 私有（`pub(crate)`）。
- `amd_adl`、`amd_adlx`、`nvapi` 仅在 Windows 编译且保持 `pub(crate)`。
- [`src/ui_contract_tests.rs`](../../src/ui_contract_tests.rs) 仅在 `#[cfg(test)]` 下编译，通过 `include_str!` 锁定关键 UI 与桥接契约（唯一窗口级 `TipsOverlay`、永久无边框、`ui_animations` 覆盖系统减弱动态、单截图主题淡化、驱动列表与热键约束、自动/手动状态隔离、性能页即时写入边界等）。

### `valstretch` binary（[`src/main.rs`](../../src/main.rs) + [`src/app/`](../../src/app/)）

```mermaid
flowchart LR
    MAIN["src/main.rs\n二进制入口"] --> MOD["app/mod.rs\nrun() 生命周期编排\nAppRuntime · 日志/通知"]
    MOD --> STARTUP["app/startup.rs\nCLI Helper · 单实例\n启动恢复 · 提权确认"]
    MOD --> WIN["app/window.rs\n软件后端 · 字体 · 动画偏好\n无边框缩放 · 主题淡化"]
    MOD --> TOAST["app/toast.rs\n独立 VS-Toast 窗口\nDPI 定位 · 悬停暂停"]
    MOD --> TRAY["app/tray.rs + tray_win.rs\n托盘菜单 · 显隐 · 退出清理"]
    MOD --> PANEL["app/driver_panel.rs\n驱动模式列表 · Monitor 面板"]
    MOD --> HK["app/hotkeys.rs\nwinit 按键捕获 · 全局热键同步"]
    MOD --> AUTO["app/auto_bridge.rs\n自动开关 · 事件映射 · 区服刷新"]
    MOD --> SET["app/settings_panel.rs\n缩放 · 性能 · 目录 · 诊断 · 灵敏度"]
```

每个二进制子模块职责单一：

- `src/main.rs`：声明 `slint::include_modules!()`、`mod app;`、`mod tray_win;`，调用 `app::run()` 并上报启动期致命错误。
- `src/app/mod.rs`：按线性顺序编排启动与退出流程，持有 `AppRuntime`（`AutoMonitorSlot`、`ManualMonitorSlot`、`tray_state`，提供显式 `shutdown()` 与 `Drop` 兜底清理）、`PendingValueUpdate<T>`、语言/Toast 通知/运行日志辅助函数。
- `src/app/startup.rs`：分发 `--export-diagnostics`、文件夹选择 helper 和两个看门狗子进程；管理单实例互斥量与唤醒事件；处理设置/热键启动隔离恢复、按需 UAC 提权确认以及自动/手动待恢复 journal 检查。
- `src/app/window.rs`：配置 Slint `software` renderer 与 winit 窗口属性、`UiAnimationPreferenceHandler::about_to_wait`、嵌入可变字体与 CJK 回落链、无边框拖拽与 `WM_NCHITTEST` 边缘缩放、单截图主题交叉淡化以及目录选择/打开。
- `src/app/toast.rs`：驱动独立 `VS-Toast` 窗口，按实际窗口 DPI 定位、保持 `NOACTIVATE + TOOLWINDOW` 并在鼠标悬停时暂停倒计时。
- `src/app/tray.rs`：绑定 `WinTray` 事件轮询（定时器持有 `Weak<RefCell<TrayState>>` 避免循环引用）、语言与自动开关状态同步、托盘显隐以及统一退出清理 `cleanup_runtime()` / `request_close()` / `quit_application()`。
- `src/app/driver_panel.rs`：驱动自定义模式枚举/创建/删除/排序/切换、自动目标选择、原桌面模式恢复以及 1200ms Monitor 设备面板轮询与逐设备开关。
- `src/app/hotkeys.rs`：录入弹窗按键映射（逻辑字母 + 物理数字/功能键/OEM 标点）、冲突检测、注册与磁盘事务性提交/回滚。
- `src/app/auto_bridge.rs`：自动模式开关预检与启动/停止、手动 Monitor 事务衔接、`MonitorDisableAutoEvent` 到 UI 状态的映射、自动页联合刷新与区服配置路径辅助函数。
- `src/app/settings_panel.rs`：启动设置灌入与 `current_settings()` 组装、NVIDIA/AMD 缩放设置双向同步、Windows 性能优化后台读写、目录检测、诊断 ZIP 导出、自启动同步、外链打开与灵敏度换算。
- `src/app/tests.rs`：集中维护 `valstretch` 二进制应用层单元测试（与 `tray_win.rs` 单元测试合计 33 项，含软件渲染器离屏交互与动画偏好测试）。

### `display-probe` binary（[`src/bin/display-probe.rs`](../../src/bin/display-probe.rs)）

独立的只读诊断可执行文件，调用 `vs::display_target::probe_active_display_targets()` 输出活动显示路径的 JSON 映射；不参与主程序运行，也不会打入发布包。

## 3. 核心业务子系统

### 显示与驱动模式子系统

```mermaid
flowchart LR
    MANUAL["manual_display_state\n手动切换与显式恢复"] --> CAT["driver_modes/catalog.rs\n统一目录组装与排序"]
    MANUAL --> PROV["driver_modes/provisioning.rs\n创建 / 发布 / 删除 / 补偿"]
    AUTO["monitor_disable_auto\n自动引导与目标切换"] --> CAT
    AUTO --> PROV
    CAT --> PROBE["display_target\nCCD + Monitor PnP + GPU 身份"]
    CAT --> WINMODES["display\nWindows DEVMODEW 枚举"]
    PROV --> NVIDIA["custom_resolution\nNVAPI + nvcpl CT"]
    PROV --> AMD["amd_adl\nADL2 timing override"]
    CAT <--> STORE["driver_modes/store.rs\nregistry 与顺序持久化"]
    PROV <--> STORE
```

- `driver_modes/types.rs` 定义统一公共模型（`GpuVendor`、`CustomModeDescriptor`、`DriverModeCatalog`、`CustomModeRequest` 等）和 `ModeIdentity` 稳定 ID。
- `driver_modes/store.rs` 管理 `custom-mode-registry.json` 与 `driver-mode-order.json`；归属匹配先比较 GPU 厂商，双方物理设备路径非空时比较路径，仅在任一侧为空（Monitor 禁用期间 Windows 清空路径）时回退比较 GDI 名称。
- `driver_modes/catalog.rs` 负责启动重试与主显示器模式目录聚合、状态匹配和排序应用。
- `driver_modes/provisioning.rs` 负责预设与自定义模式的批量创建（任一失败逆序清理）、已有 Windows 模式复用登记、缓存补发、安全删除（含外部模式确认）。

### Monitor 自动拉伸子系统

```mermaid
flowchart TD
    WAIT["WaitingForGame\n轮询 VALORANT PID + 多源区服证据"] --> PREP["RecheckingPrerequisites\n可选 cfg 协作 · 复检引导/目标模式 · 保存原始快照"]
    PREP --> JOURNAL["预写 schema 2 journal\n启动独立 watchdog 握手"]
    JOURNAL --> WINWAIT["WaitingForGameWindow\n等待游戏窗口可见且稳定"]
    WINWAIT --> DIS["DisablingMonitors\n禁用全部已启动 present Monitor"]
    DIS --> GUIDE["SwitchingGuideMode → WaitingForGuideWindow\n切换 1280×882 · 验证客户区与桌面"]
    GUIDE --> DELAY["WaitingForGuideDelay\n按设定时长等待（可响应中止）"]
    DELAY --> TARGET["SwitchingTargetMode → Active\n切换目标 4:3 模式 · 每秒只读观测"]
    TARGET --> RESTORE["Restoring\n逆序启用 Monitor → 按物理身份恢复原桌面快照"]
    RESTORE --> DONE["清理 journal\n退出后可选重申 cfg → 回到 WaitingForGame"]
```

`monitor_disable_auto/` 内部分为五个清晰模块：

- `monitor_disable_auto.rs`：状态机主循环、`MonitorDisableAuto` 句柄与事件定义。
- `source.rs`：`DisplaySource` 物理身份（接口路径 + 实例 ID）与跨禁用/启用周期的 GDI 重解析。
- `cfg_sync.rs`：多源区服解析、可选 `GameUserSettings.ini` 合规修复与退出后重申。
- `observation.rs`：`Active` 阶段每秒只读采样桌面模式、游戏窗口客户区和前台 PID。
- `transaction.rs`：schema 2 journal 读写、`TransactionOps` 抽象、外部状态应用/恢复和崩溃 watchdog。

### Monitor 手动设备子系统

```text
monitor_device            低层 SetupAPI / cfgmgr32 Monitor 枚举与启停
      ↑
monitor_disable_route     手动事务：只管理 Monitor devnode、journal 与 watchdog
      ↑
app/driver_panel.rs       手动面板按钮、逐设备切换与退出编排
```

手动 Monitor 事务与自动事务拥有独立的 journal、生命周期与恢复语义，不共用恢复文件。

### 游戏配置与区服子系统

- 国服使用账户快照 `Config\<LastKnownUser*>\WindowsClient\GameUserSettings.ini`（自动配置协作同时维护已存在的顶层同步文件）；国际服使用顶层 `Config\WindowsClient\GameUserSettings.ini`。
- 进程区服由 `process.rs` 综合安装路径、父进程、Authenticode 签名与活动 TCP 连接反向 DNS 判定。
- 配置修复仅在开启「允许修改 cfg」且区服和配置定位明确时执行，只维护 `bShouldLetterbox`、`bLastConfirmedShouldLetterbox` 和 `FullscreenMode`，不创建备份文件，也不阻塞显示事务。

### 缩放、性能优化与灵敏度子系统

- **缩放（`scaling.rs`）**：仅由高级设置读写——NVIDIA 经 `nvcpl.dll` 读写 `0x66`（模式/设备）与 `0x67`（覆盖），AMD 经 `amd_adl` + `amd_adlx` 读写缩放模式、GPU 缩放、整倍缩放与 HDCP。驱动模式切换和自动拉伸周期均不改动缩放设置。
- **性能优化（`performance.rs`）**：即时写入并回读验证 Windows 游戏模式、控制器启动 Game Bar、后台录制与高性能电源计划，不保存原值快照，部分失败不回滚已成功项。详见 [Windows 性能优化子系统](12-performance-optimization.md)。
- **灵敏度换算（`sensitivity.rs`）**：纯 `f64` 逻辑模块，提供 `16:9 → 4:3`（`0.75`）与 `CS2 ↔ VALORANT`（`0.022 / 0.07` 同 `cm/360`）换算。

## 4. 线程与事件模型

### UI 主线程

Slint 事件循环是修改 UI 属性的唯一线程。所有后台线程均通过 `Weak<AppWindow>` 与 `upgrade_in_event_loop` 回传结果。

### 后台线程与辅助进程

| 线程/进程 | 创建者 | 停止方式 | 职责 |
|---|---|---|---|
| Monitor 自动线程 | `MonitorDisableAuto::start` | atomic stop + `join` | 游戏进程监听、事务执行、观测与恢复 |
| 托盘消息线程 | `WinTray::new` | Win32 退出消息与 `Drop` | 托盘图标、右键菜单、`WM_HOTKEY` 分发 |
| Watchdog 进程 | `monitor_disable_auto` / `monitor_disable_route` | 父进程退出或 journal 清理 | 主进程异常退出后恢复 Monitor 与桌面 |
| 文件夹选择 helper | `app/window.rs` | 对话框关闭自然退出 | 隔离原生文件对话框 COM/消息循环 |
| 短生命周期工作线程 | `app/{driver_panel,auto_bridge,settings_panel,toast,window}.rs` | 任务完成即退出 | 驱动枚举/创建/切换、性能读写、目录探测、诊断打包、Toast/缩放动画 |

## 5. 状态所有权

| 状态域 | 持久化位置 | 写入时机 | 恢复/清理责任 |
|---|---|---|---|
| 应用设置 | `settings.json` | UI 设置变更提交时 | 容错加载缺失/未知字段；损坏时经用户确认隔离并重建 |
| 自动 Monitor + 显示事务 | `monitor-disable-auto-transaction.json` | 每局修改外部状态前 | 游戏退出、关闭自动、程序退出、启动恢复、watchdog |
| 手动 Monitor 事务 | `monitor-disable-transaction.json` | 手动禁用前 / 逐设备切换时 | 用户启用、开启自动前衔接、程序退出、`Drop`、watchdog |
| 手动桌面原模式快照 | `manual-display-state.json` | 首次手动切换分辨率前 | 切换失败时回滚；成功后仅由用户显式点击恢复 |
| 自定义模式所有权 | `custom-mode-registry.json` | 创建或复用登记模式时 | 仅用户显式删除或注销 |
| 模式排序 | `driver-mode-order.json` | 拖动排序时 | 持久化保留，新模式自动置顶 |
| 模式全局快捷键 | `driver-mode-hotkeys.json` | 保存/清除绑定时 | 删除模式时联动清除；退出仅注销运行时注册 |
| 游戏 INI 协作字段 | `GameUserSettings.ini` | 自动周期允许改 cfg 时 | 永久修正，不备份、不回滚 |
| NVIDIA/AMD 缩放设置 | 显卡驱动（`0x66`/`0x67`/ADLX） | 高级设置用户操作时 | 不随游戏或应用生命周期修改 |
| Windows 性能优化 | Windows 注册表与电源计划 | 性能页开关拨动时即时写入 | 即时生效并回读，无快照恢复 |

## 6. 恢复架构

系统事务恢复严格遵循三条不变量：

1. **先记录、后修改**：修改 Monitor 或桌面状态前，原子写入 journal 并完成独立 watchdog 握手。
2. **尽力完成、聚合报错**：逐台逆序恢复 Monitor，无论某台是否失败都继续处理其余设备并始终尝试恢复原始桌面快照，最终聚合所有错误。
3. **失败保留现场**：任何恢复步骤出错时都保留 journal 文件，供下次启动或重新触发时继续恢复。

自动事务（schema 2）恢复流程固定为：标记 `Restoring` → 逆序对照快照与当前 present 列表启用原 `started` 设备 → 用 `display_source`（接口路径 + 实例 ID）唯一解析当前 GDI 名称并恢复完整 `DisplayModeSnapshot` → 全成功才删除 journal。

## 7. 错误传播与日志

- 底层模块使用 `anyhow::Result` 并通过 `Context` 附加对象信息（路径、设备 ID、区服、模式、驱动来源）。
- 错误链经状态机决定回滚/停止边界后，由 `src/app/` 映射为统一的多语言引导文案。
- `runtime_log.rs` 统一分发到 `env_logger` 终端、`%APPDATA%\valstretch\valstretch.log` 轮转文件以及应用内运行日志区；`diagnostics/` 记录结构化操作事件与环境检查点，支持一键导出 ZIP 诊断包。

## 8. 平台隔离与编译期门禁

- Windows 专属代码通过 `#[cfg(windows)]` 隔离，使 `cargo test --locked --no-default-features --lib` 在非 Windows 环境也可运行核心逻辑与契约测试。
- [`build.rs`](../../build.rs) 在每次构建时校验 `assets/i18n/` 下全部 7 个 TOML 文件的 key 集合完全一致，生成编译期静态二分查找表，按 edition `1.19` 编译 `ui/app-window.slint`，并在 Windows MSVC 下嵌入 `icon.rc`。
- 占位符一致性由 `i18n::tests` 单元测试锁定。

## 9. 架构边界准则

优先下沉到 `vs` library crate：

- 可用纯输入/输出表达且需要边界测试的规则。
- 涉及事务状态机、持久化 schema、驱动/Win32 抽象或错误根因分类的逻辑。

保留在 `src/app/` binary 模块：

- Slint 属性同步、回调接线、弱引用事件循环派发。
- 原生窗口、Toast、托盘与按键捕获等桌面外壳集成。
