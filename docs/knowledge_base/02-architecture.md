# 系统架构

## 1. 分层模型

ValStretch 将可跨平台测试的业务逻辑放在 `vs` library crate，将窗口、托盘、系统通知和 Slint 事件桥接放在 `valstretch` binary crate。

```mermaid
flowchart TB
    UI[ui/*.slint\n界面声明] --> MAIN[src/main.rs\nUI 桥接与应用编排]
    MAIN --> APP[src/app_controller.rs / app_runtime.rs / slint_adapter.rs\n设置、后台生命周期与窗口绑定]
    MAIN --> CORE[src/lib.rs 导出的核心模块]
    APP --> CORE
    CORE --> CFG[config / settings / i18n]
    CORE --> FLOW[monitor / monitor_disable_auto]
    CORE --> MODE[display / driver_modes / manual_display_state]
    CORE --> DEV[monitor_device / monitor_disable_route]
    CORE --> SCALE[scaling]
    CORE --> PERF[performance]
    MODE --> WIN[Win32 GDI / CCD / SetupAPI]
    DEV --> WIN
    SCALE --> DRIVER[NVAPI / nvcpl 控制面板 API / AMD ADL2 与 ADLX]
    MODE --> DRIVER
    MAIN --> TRAY[tray_win / winit / rfd]
```

依赖方向的原则是：

- `.slint` 不直接调用系统 API，只暴露属性和 callback。
- `main.rs` 负责把 UI 事件转换为核心模块调用，并把事件切回 Slint event loop。
- 核心业务模块不依赖 Slint。
- 厂商私有接口被压在 `custom_resolution.rs`、`amd_adl.rs`、`amd_adlx.rs`、`nvapi.rs`、`nvcpl.rs` 和 `scaling.rs` 边界内。
- 平台无关模块通过 `#[cfg(windows)]` 的 `imp` 实现和非 Windows 显式错误实现维持可测试性，不提供伪成功 fallback。

## 2. crate 边界

### `vs` library

[`src/lib.rs`](../../src/lib.rs) 导出：

```text
app_paths
atomic_file
autostart
config
custom_resolution
diagnostics
display
display_target
driver_mode_hotkeys
driver_modes
elevation
i18n
legacy_route_recovery
manual_display_state
monitor
monitor_device
monitor_disable_auto
monitor_disable_route
performance
process
runtime_log
scaling
sensitivity
settings
```

`recovery` 和 `nvcpl` 是 crate 内部模块；`amd_adl`、`amd_adlx` 和 `nvapi` 只在 Windows 编译且保持 `pub(crate)`。这避免 UI 或其他模块直接依赖恢复基础设施和厂商 ABI 细节。

`lib.rs` 还包含大量 UI 契约测试。它们以 `include_str!` 检查 Slint 和 Rust 桥接源码中的结构性不变量，例如：

- Tips 只使用一个窗口级 overlay。
- Monitor 自动开关开启期间不能编辑模式列表；仅在本局事务进入 `Active` 后，设备面板才允许临时切换快照中的 present Monitor，不改退出恢复目标。
- 主题过渡只复用一张截图。
- 驱动模式应用、删除、排序、跨滚动区域拖拽和当前状态按钮符合约定。
- 灵敏度换算三种模式、固定控件宽度和 callback 桥接保持可用。
- 软件 renderer 下图标按钮颜色和渲染结构不退化。
- 性能页开关目标 `selected` 与 Windows 实际状态 `active` 保持分离。

这些测试不是视觉快照，但会阻止关键 UI 架构被不经意改回已知有问题的实现。

### `valstretch` binary

[`src/main.rs`](../../src/main.rs) 与三个私有子模块共同组成应用 composition root：

- 初始化后端、日志、字体、窗口和单实例。
- 通过 `AppController` 持有启动时严格载入的完整设置，并注入 UI 属性。
- 注册 UI callback。
- 通过 `AppRuntime` 集中管理传统自动、Monitor 自动和手动 Monitor 句柄生命周期。
- 通过 `SlintAdapter` 收口图标字体、版本和 Toast 主题等窗口绑定。
- 把后台事件通过 `upgrade_in_event_loop` 送回 UI 线程。
- 管理托盘、全局快捷键、永久无边框 winit 窗口事件、Toast HWND 和启动项。
- 在退出时停止自动监控、恢复活动 Monitor 事务、注销快捷键并保存设置。

`main.rs` 仍负责大量 UI 编排和桥接；可独立测试的规则应下沉到 library 模块，后台所有权和窗口初始化分别归入现有二进制子模块，不应重新复制到 callback 闭包里。

## 3. 业务子系统

### 配置子系统

```text
传统（手动选区服 / 自动识别） → find_ini_files → apply_with_backup → restore_backup
Monitor 自动（允许改 cfg，且区服和目录明确） → find_monitor_auto_ini_files
    → 按窗口模式和填充目标检查，必要时修正；不备份、不恢复旧 INI
Monitor 手动 → 不使用 INI 写入路径
```

传统自动把本局文件列表和原桌面宽高记入 journal；传统手动根据当前所选区服恢复，原桌面宽高只在内存中。Monitor 自动的 cfg 修正不是显示事务的前置条件。字段、写入范围和异常处理见[数据与配置](05-data-and-configuration.md)。

### 灵敏度换算子系统

`sensitivity.rs` 是不依赖 Slint 或 Windows 的纯逻辑模块：

```text
Slint 输入/模式索引
        -> main.rs 清理输入并解析 f64
        -> SensitivityConversion::from_index
        -> sensitivity::convert
        -> sensitivity::format_result
        -> Slint 结果文本
```

`16:9 -> 4:3` 使用 `0.75`；CS2/VALORANT 使用 `0.022/0.07` 及其倒数保持同 DPI 下的 `cm/360`。显示最多保留三位小数并去掉末尾零，内部计算仍使用 `f64` 精确比例。UI 中展示的简写系数不能反过来成为计算真相来源。

### 显示与驱动模式子系统

```mermaid
flowchart LR
    PROBE[display_target\n活动显示身份] --> CATALOG[driver_modes\n统一目录]
    WINMODES[display\nWindows 模式目录] --> CATALOG
    NVIDIA[custom_resolution\nNVIDIA 驱动模式] --> CATALOG
    AMD[amd_adl\nAMD timing override] --> CATALOG
    CATALOG --> MANUAL[manual_display_state\n手动切换/恢复]
    CATALOG --> AUTO[monitor_disable_auto\n自动精确切换]
```

`driver_modes` 是上层唯一应依赖的模式目录抽象。它负责供应商选择、稳定 ID、所有权 registry、模式顺序、创建回滚、精确解析和删除策略。

三类身份各有用途：稳定 ID 来自 `ModeIdentity`，只标识模式；registry 按显卡厂商和物理路径判定条目归属，任一侧无路径才比较 GDI 名；自动事务另存接口路径和实例 ID，用于恢复时重新解析 GDI 名。不能用任何一项代替其余两项。

### Monitor 设备子系统

```text
monitor_device                  低层设备枚举/启用/禁用
      ↑
monitor_disable_route           手动事务，只恢复 Monitor
      ↑
main.rs                         用户操作与退出编排

monitor_device                  同一低层接口
      ↑
monitor_disable_auto            自动事务，恢复 Monitor + 桌面模式
```

手动与自动事务不能共享同一个 journal，因为持久化字段、生命周期和恢复责任不同。

### 缩放子系统

`scaling.rs` 为 UI 和传统应用流程提供统一入口：

- NVIDIA：advanced scaling method/device、override 和对所有 display target 的全屏 GPU scaling。
- AMD：ADLX scaling mode、GPU scaling、integer scaling 和 HDCP。
- 自动应用仅更新应由该流程拥有的设置；不会顺带切换独立 override。

### 性能优化子系统

`performance.rs` 管理 Windows 游戏模式、控制器启动 Game Bar、后台录制和活动电源计划。它是即时写入模块：只写入用户选中的目标值并回读验证，不保存原始设置，也不创建恢复事务。

```text
Slint selected 目标值
        -> main.rs 后台线程
        -> performance::set_option
        -> 写入并复检 Windows 状态
        -> PerformanceStatus { active }
        -> event loop 同步 active / selected
```

每次只写入被拨动的项目，其他项目保持当前系统状态。部分写入或复检失败时不回滚已经成功写入的项目，界面刷新实际状态并指导用户处理根因后再次拨动开关重试。完整合同见 [Windows 性能优化子系统](12-performance-optimization.md)。

## 4. 线程与事件模型

### UI 主线程

Slint event loop 是所有 UI 属性更新的唯一线程。后台任务不得直接持有 `AppWindow` 强引用跨线程操作，而应持有 weak handle，并使用：

```rust
weak.upgrade_in_event_loop(move |ui| {
    // 更新属性、日志或 Toast
});
```

### 长生命周期线程

| 线程/进程 | 创建者 | 停止方式 | 责任 |
|---|---|---|---|
| 传统自动监控线程 | `Monitor::start` | atomic stop + `join` | 轮询进程、应用、恢复 |
| Monitor 自动线程 | `MonitorDisableAuto::start` | atomic stop + `join` | 完整 PID 事务 |
| 托盘线程 | `WinTray` | Win32 消息退出与 `Drop` | 图标、菜单、`WM_HOTKEY` |
| Watchdog helper 进程 | Monitor 事务模块 | 父进程退出或事务结束 | 崩溃后恢复外部状态 |
| 文件夹选择 helper | `main.rs` | helper 自然退出 | 隔离原生对话框生命周期 |

性能状态查询和应用是短生命周期后台任务，不进入长生命周期句柄表；它们仍必须通过 weak handle 和 `upgrade_in_event_loop` 返回 UI，并用 `performance-busy` 拒绝并发操作。

后台线程应分段等待，周期检查 stop 信号。传统监控的 `sleep_responsive()` 以短步长睡眠；Monitor 自动在窗口等待、引导延迟和退出等待期间持续检查停止/进程退出条件。

### 事件枚举

传统监控通过 `MonitorEvent` 报告：

- `GameRunning(bool)`
- `Applied { files, from_res, to_res, region }`
- `Restored { res }`
- `Log(String)`
- `Error(String)`

Monitor 自动通过 `MonitorDisableAutoEvent` 报告模式目录、阶段、应用、恢复、本 PID 失败、致命错误和日志。`main.rs` 将这些事件映射到状态文本、运行日志、Toast 和 UI 锁定状态。

## 5. 状态所有权

这是项目最重要的架构边界之一：

| 状态域 | 拥有者 | 写入时机 | 恢复责任 |
|---|---|---|---|
| 传统 INI 原文 | `.valbak` | 传统路线首次应用 | 自动随游戏退出/监控停止恢复；手动需显式恢复 |
| Monitor 自动 INI 配置协作 | `config` 尽力修复 | 允许改 cfg 时处理 PID；确认退出、显示已恢复且无其他游戏 PID 后可再写 | 不恢复旧值；失败只告警 |
| 手动 Monitor 状态 | `monitor-disable-transaction.json` | 批量操作前记录；手动单台操作更新该设备的恢复目标 | 用户显式恢复、退出、Drop、watchdog |
| 自动 Monitor + 显示状态 | `monitor-disable-auto-transaction.json` | 每局改变外部状态前 | 游戏退出、停止、失败、watchdog |
| Monitor 手动桌面原模式 | `manual-display-state.json` | 第一次实际切换前 | 切换失败时尝试回滚；切换成功后由用户显式恢复，无倒计时 |
| 自定义模式所有权 | `custom-mode-registry.json` | 创建或登记模式时 | 仅用户显式删除/注销 |
| 模式排序 | `driver-mode-order.json` | 拖动排序时 | 不自动恢复 |
| 模式快捷键 | `driver-mode-hotkeys.json` | 保存绑定时 | 删除模式时清除；退出只注销运行时注册 |
| NVIDIA override | 驱动 `0x67` + `settings.json` 最后已知值 | 用户开关 | 不随游戏或应用退出切换 |
| 性能优化当前状态 | Windows 注册表与电源 API | 用户拨动对应开关后即时写入并回读 | 不提供自动恢复；失败时保留已成功写入的状态并指导刷新重试 |

跨状态域自动恢复通常是 bug。例如手动启用 Monitor 不应顺带恢复桌面模式，应用桌面模式也不应提交 GPU 缩放设置。

## 6. 恢复架构

恢复遵循三条规则：

1. **预写 journal**：外部状态改变前持久化足够信息。
2. **独立 watchdog**：主进程崩溃时仍可恢复。
3. **尽力并聚合错误**：一项恢复失败不阻止其余恢复动作。

Monitor 自动恢复顺序固定为：

```text
把 journal 标记为 Restoring
    ↓
逆序对照快照与当前 present 列表，只启用原先 started 而现已停止的设备
    ↓
无论设备恢复是否失败，都用 display_source 的接口路径和实例 ID 唯一解析当前 GDI 名，尝试恢复完整 DisplayModeSnapshot
    ↓
全部成功：删除 journal
存在错误：保留 journal，聚合上报
```

上述 `display_source` 是自动 journal schema `2` 的必填字段。旧记录不能从当前模式 registry 补全；请保留记录，用生成它的版本正常恢复后再升级。传统 cfg **自动**恢复也不会因第一个 INI 失败而跳过后续 INI 或桌面宽高恢复，但它不使用完整显示快照。

## 7. 错误传播

底层模块使用 `anyhow::Result` 或 `io::Result`，并通过 `Context` 添加对象信息。错误不应在低层被转换成“未找到”或空列表，除非空结果就是公开 API 的明确语义。

推荐的错误链：

```text
Win32/驱动/文件系统错误
  -> 模块添加路径、设备、模式等上下文
  -> 状态机决定回滚或停止边界
  -> main.rs 选择统一 i18n 引导文案
  -> 运行日志保留技术细节，Toast 提供可执行动作
```

`runtime_log.rs` 同时保留 `env_logger` 输出、`%APPDATA%\valstretch\valstretch.log` 持久化文件和 UI 镜像。不要用 UI 日志替代真正的 `log` 记录，也不要只向终端写用户无法看到的恢复错误。

## 8. 平台隔离

典型模块结构：

```rust
#[cfg(windows)]
mod imp {
    // 真正 Win32/驱动实现
}

#[cfg(not(windows))]
mod imp {
    // 返回明确“不支持当前平台”的错误，或仅保留纯逻辑操作
}
```

非 Windows 分支的目的，是让纯逻辑测试和类型检查可运行，不是声称功能可用。禁止返回伪造设备、伪成功报告或悄悄跳过关键步骤。

## 9. 编译期架构门禁

[`build.rs`](../../build.rs) 在每次构建时：

1. 读取七个 i18n TOML。
2. 扁平化所有字符串 key。
3. 强制每个语言的 key 集合与 `zh-CN.toml` 完全一致。
4. 生成按 key 排序的静态翻译表，并编译 `ui/app-window.slint`。运行时二分查询，不解析 TOML。
5. 尝试嵌入 `icon.rc`。工程要求只对 Windows MSVC **目标**执行；当前分支用构建脚本自身的 `cfg!`，实际判断的是 **host**。原生 MSVC 构建不能验证交叉目标会跳过此调用。

因此 i18n key 不一致和 Slint 语法错误会在编译期失败；占位符一致性由单元测试检查，不是普通构建的门禁。

## 10. 架构改动判断

出现以下信号时应优先下沉到核心模块，而不是继续修改 `main.rs`：

- 规则可用纯输入/输出表达并需要边界测试。
- 同一校验在手动、自动或启动恢复中重复。
- callback 闭包开始直接操作多个持久化文件或多个外部状态域。
- UI 文案分支依赖底层错误字符串匹配。

出现以下信号时应保留在 `main.rs`：

- 只涉及 Slint 属性同步、Toast、窗口位置或托盘文本。
- 需要把后台事件切回 UI event loop。
- 负责组合多个已经有清晰事务边界的服务，但不新增业务规则。
