# 禁用监视器并创建自定义分辨率路线技术分析

> 状态：历史设计分析，保留用于记录早期 NVIDIA-only 方案与风险判断
> 当前实现：已改为手动 Monitor 管理 + NVIDIA/AMD 驱动模式管理，见 [`technical.md`](technical.md)
> 实施记录：本次执行计划、完成标准和验证结果见 [`monitor-disable-route-plan.md`](monitor-disable-route-plan.md)
> 目标：记录“禁用 Windows 监视器设备节点，再创建并切换到自定义分辨率”路线在实现前的可行性分析。

本文后续“当前实现”“首版范围”和待验证结论均以当时分支为背景，不再代表现行代码。现行恢复语义、状态文件和 AMD ADL2 调用顺序以 `technical.md` 与源码为准。

## 1. 结论摘要

这条路线在技术上具备验证价值，但目前只能判定为“有条件可行”，不能直接并入现有应用流程。

原因不是禁用设备本身难以调用，而是整个操作横跨了三个相互独立的状态域：

1. Windows 显示拓扑与当前桌面模式；
2. Monitor 即插即用设备节点的启用状态；
3. NVIDIA 驱动中的自定义 timing 与 GPU 缩放状态。

现有 `src/display.rs` 只使用 `EnumDisplaySettingsW` 和 `ChangeDisplaySettingsExW` 读取、切换主显示器的已有模式。`ChangeDisplaySettingsExW` 不能向驱动注册一个原本不存在的模式，所以无法单独实现该路线。

建议用公开 NVAPI 的 custom display 接口完成自定义模式试用、保存和删除，用 Windows Configuration Manager / SetupAPI 精确禁用目标 Monitor 设备节点，并用一个持久化事务协调应用与恢复。任何阶段失败都必须显式中止并按事务记录回滚，禁止静默改走现有分辨率路线。

在进入产品实现前，应先完成独立命令行 PoC。PoC 必须回答以下两个硬件相关问题：

- 禁用目标 Monitor 设备节点后，指定 NVIDIA 输出是否仍保持活动并可被 NVAPI 寻址；
- 新模式创建后能否立即重新启用 Monitor，还是必须在游戏期间保持禁用。

不同驱动版本、接口类型和显示设备可能给出不同结果。在没有实机证据前，不应把“禁用 Monitor”等同于“显卡驱动不再读取 EDID”。NVIDIA 驱动仍可能通过显示链路直接获取 EDID，禁用 Windows Monitor 类设备只会改变 Windows PnP/模式过滤链路中的一部分状态。

### 1.1 当时实现进度（历史）

本分支已经把该方案实现为与原 cfg/ini 路线并列的实验性路线：

- `src/display_target.rs`：只读映射 CCD、Monitor interface、PnP instance ID 与 NVIDIA display ID；
- `src/monitor_device.rs`：验证 Monitor class 后进行非持久禁用/启用，并检查管理员令牌和状态超时；
- `src/custom_resolution.rs`：按 NVIDIA 官方 NVAPI SDK 的 custom display ABI 执行 timing、枚举、trial、save、revert 和精确删除；
- `src/monitor_disable_route.rs`：持久化事务、custom-mode 所有权、应用、启动恢复，以及主进程异常退出时由同一 exe 内部 helper 执行的独立恢复看门狗；
- 当时存在的禁用 Monitor 自动辅助模块（现已删除）：只监控 VALORANT 进程，不定位或改写游戏配置；
- `src/bin/display-probe.rs`：无副作用的显示身份探针；
- 高级设置中的 `resolution_route`：`0` 保持原有 cfg/已有模式路线，`1` 选择禁用 Monitor 路线。

现有 `src/config.rs`、`src/display.rs` 与 `src/monitor.rs` 的旧路线实现没有被替换。新路线不调用 `config::apply_with_backup`、`display::set_resolution` 或 `monitor::apply_all`，失败时也不会静默改走旧路线。

当前开发机已实测只读探针能够把主显示器 CCD path 精确匹配到 Monitor instance ID，并保留 `60000/1001` 这类分数刷新率；该机器没有 NVIDIA 驱动，因此 NVAPI custom display、实际禁用和黑屏恢复尚未进行硬件写入验证。产品发布前仍必须完成本文第 13～15 节的专用 NVIDIA 测试机验证。

## 2. 术语与目标边界

本文中的“监视器”是设备管理器“监视器”分类下的 Monitor PnP 设备节点，不是 NVIDIA Display Adapter，也不是关闭物理屏幕电源。

- 禁用 Monitor 设备节点：目标通常形如 `DISPLAY\...`，屏幕可能继续输出，只是不再由原 Monitor 设备栈以原状态参与模式枚举。
- 禁用显示适配器：禁用 NVIDIA GPU 本身，可能使系统切换到 Microsoft Basic Display Adapter。这不属于本方案，必须禁止。
- 创建分辨率：向 NVIDIA 驱动提交包含宽、高、刷新率与 timing 的 custom display，而不是只向 `ChangeDisplaySettingsExW` 填写一个宽高。
- 真实拉伸：游戏实际渲染目标宽高比的帧缓冲，再由 GPU 全屏缩放到面板原生尺寸。创建模式本身不会自动产生拉伸。

目标路线以 `1440×1080` 为例，但必须把刷新率作为模式身份的一部分。`1440×1080@60 Hz` 与 `1440×1080@239.76 Hz` 是两个不同模式，不能只保存 `(1440, 1080)`。

### 2.1 首版范围

首版只考虑以下环境：

- Windows 10/11；
- NVIDIA GPU；
- 单个活动显示路径，或者能够无歧义绑定的主显示路径；
- 显示器直接由 NVIDIA GPU 驱动；
- 扩展模式，不支持克隆、MST 分支、USB 显卡、远程桌面和虚拟显示器；
- 目标刷新率默认继承当前模式的精确刷新率；
- 用户明确选择实验性路线并同意管理员提权与黑屏恢复守护。

以下环境首版应直接报错，不做兼容或 fallback：

- 笔记本内屏由核显驱动、NVIDIA 仅作为渲染设备的 Optimus/混合显卡路径；
- 目标输出与 Monitor 设备节点无法一一映射；
- 当前为复制/镜像拓扑；
- NVAPI 不可用或目标不是 NVIDIA 显示输出；
- 禁用操作要求重启才能生效；
- 无法生成或验证目标 timing；
- 恢复事务尚未清理。

## 3. 当前实现与缺口

### 3.1 当前调用路径

手动模式的现有流程位于 `src/main.rs`：

```text
备份并改写 GameUserSettings.ini
  -> 首次应用时保存当前 (width, height)
  -> display::set_resolution(width, height)
  -> scaling::apply_fullscreen_scaling()
```

自动模式位于 `src/monitor.rs`：

```text
检测 VALORANT 进程
  -> 根据进程路径选择区服配置
  -> 保存当前 (width, height)
  -> 改写 ini 并切换已有显示模式
  -> 游戏退出、关闭自动模式或 Monitor Drop 时恢复 ini 和分辨率
```

`src/scaling.rs` 已有两条 NVIDIA 路径：

- NVAPI display-config 路径将活动显示目标设为 GPU 全屏缩放；
- NVIDIA App `nvcpl.dll` 路径读写 advanced scaling 和独立的 scaling override。

自定义分辨率路线应继续遵守当前约束：应用时可以设置 advanced scaling 为“全屏幕 + GPU”，但不能擅自改变 `0x67` scaling override。退出游戏或应用时也不自动切换该 override。

### 3.2 现有模型不足

当前只保存 `(u32, u32)`，不能可靠恢复本方案。至少还缺少：

- GDI 显示设备名，例如 `\\.\\DISPLAY1`；
- Windows CCD adapter LUID、source ID、target ID；
- Monitor device interface path 与 PnP instance ID；
- 当前刷新率的分子/分母，而非四舍五入的整数 Hz；
- 色深、扫描方式、旋转方向、桌面位置；
- 当前显示拓扑和所有受影响的 path/mode；
- 目标 NVIDIA display ID；
- 自定义模式在操作前是否已经存在；
- Monitor 设备节点在操作前是否已启用；
- 事务当前执行到哪个阶段。

因此不能在现有 `saved_res_slot: Option<(u32, u32)>` 或 `AppliedState.saved_res` 上继续叠加布尔值。应引入结构化的显示快照和独立事务。

## 4. 可选技术路径

### 4.1 仅使用 ChangeDisplaySettingsExW

不可满足需求。

`ChangeDisplaySettingsExW` 可以测试或切换驱动已经接受的 `DEVMODE`，但提交一个未知宽高通常只会得到 `DISP_CHANGE_BADMODE`。即使禁用了 Monitor 设备节点，该 API 也没有“永久注册 custom timing”的语义。

它仍可用于以下两个步骤：

- 在提交前用 `CDS_TEST` 验证驱动是否接受准备切换的模式；
- 自定义模式已经由 NVAPI 保存并重新枚举后，切换或恢复指定 GDI 显示设备。

调用时必须传入绑定目标的设备名，不能继续使用 `PCWSTR::null()` 隐式选择主显示器。

### 4.2 Windows CCD / SetDisplayConfig

CCD 适合读取和恢复拓扑、精确绑定 source/target，并携带精确刷新率信息，但不应被当作通用 custom timing 注册接口。

本方案应使用：

- `QueryDisplayConfig` 获取活动 path 和 mode；
- `DisplayConfigGetDeviceInfo` 获取 GDI source name、target friendly name 与 `monitorDevicePath`；
- `SetDisplayConfig` 恢复完整拓扑，或在已注册模式集合中应用指定配置。

CCD 是身份绑定和恢复的真相来源之一，不负责替代 NVIDIA custom display API。

### 4.3 NVIDIA App CT 与 NVAPI 枚举

实机验证表明，只调用公开 NVAPI 的 `TryCustomDisplay` / `SaveCustomDisplay` 会把 timing 写入 `CustomDisplay` 目录，却不一定把逻辑分辨率发布到 NVIDIA App 的 unsupported-resolution cache。此时 `NvAPI_DISP_EnumCustomDisplay` 能看到模式，但 NVIDIA App 和 Windows `EnumDisplaySettingsW` 都看不到，模式无法应用。

当前实现使用已安装 NVIDIA App `nvcpl.dll` 的 custom timing API完成创建和删除，NVAPI 只负责 display ID 映射与 custom catalog 精确枚举。创建链路为：

```text
解析并锁定 NVIDIA display ID
  -> NvCplApiCTCalc（驱动 AUTO timing policy）
  -> NvCplApiCTTest(Set)
  -> NvCplApiCTTest(Save)
  -> AddUnsupportedResolutionToCache（写入逻辑宽高）
  -> FlushUnsupportedResolutionCacheToStorage
  -> RefreshPersistedUnsupportedResolutionsCache
  -> NVAPI custom catalog 精确枚举验证
  -> EnumDisplaySettingsW + CDS_TEST 验证 Windows 模式
```

`CTCalc` 返回的后端扫描宽度可以按 timing 单元对齐，例如逻辑 1980×1440 对应后端 1984×1440；两者不应被要求相等。unsupported-resolution cache 必须写逻辑 1980×1440，不能写后端宽度。任一步失败只用 `NvCplApiCTDelete` 删除本次事务创建且 fingerprint 匹配的 timing。删除用户选择的 custom timing 也使用 CTDelete，避免 unsupported-resolution cache 残留。

### 4.4 EDID override

不建议作为本路线首版实现。

EDID override 通常涉及 Monitor INF、注册表设备参数、设备重新枚举，部分环境还涉及驱动签名或重启。它比临时 NVAPI custom display 更持久，错误恢复成本更高，也更容易影响应用之外的系统状态。

如果 NVAPI 路线实测无法创建所需模式，应把 EDID override 作为单独项目重新评估，而不是在运行时静默 fallback。

### 4.5 控制面板 UI 自动化或修改私有注册表

不采用。UI 自动化受语言、版本和窗口结构影响，私有注册表键缺少稳定契约，两者都无法满足可验证恢复要求。

## 5. 目标显示器的精确绑定

“禁用第一个 Monitor”是不可接受的。枚举顺序不稳定，多显示器机器上极易禁错设备。

建议映射链如下：

```text
QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)
  -> DISPLAYCONFIG_PATH_INFO(source, target)
  -> DisplayConfigGetDeviceInfo(source name)
       得到 \\.\DISPLAYn
  -> DisplayConfigGetDeviceInfo(target name)
       得到 monitorDevicePath
  -> SetupDi 枚举 GUID_DEVINTERFACE_MONITOR
       用 device interface path 匹配 SP_DEVINFO_DATA
  -> SetupDiGetDeviceInstanceIdW / CM_Get_Device_IDW
       得到稳定的 PnP instance ID
  -> NVAPI 显示枚举
       把同一 Windows source/target 绑定到 NVIDIA display ID
```

需要同时保存三类身份：

| 身份 | 用途 | 生命周期 |
|---|---|---|
| CCD adapter LUID + source/target ID | 当前拓扑与模式恢复 | 拓扑变化后可能失效 |
| Monitor PnP instance ID | 禁用后重新定位并启用同一设备节点 | 同一次硬件连接通常稳定 |
| NVIDIA display ID | custom display 与缩放调用 | 驱动重启或拓扑变化后需重新解析 |

不能假设其中任何一个标识可以永久替代另外两个。每次启动事务前都要重新建立映射；禁用之后不得靠枚举序号重新选择目标。

## 6. 禁用与启用 Monitor 设备节点

建议使用 Configuration Manager API，并通过 SetupAPI 完成目标枚举：

- `SetupDiGetClassDevsW` / `SetupDiEnumDeviceInterfaces`；
- `SetupDiGetDeviceInterfaceDetailW`；
- `CM_Get_DevNode_Status`；
- `CM_Disable_DevNode`；
- `CM_Enable_DevNode`；
- 必要时通过 instance ID 重新 `CM_Locate_DevNodeW`。

要求：

1. 操作前确认设备类是 Monitor，实例 ID 与目标 CCD path 的 `monitorDevicePath` 匹配；
2. 禁止对 display adapter 类调用禁用；
3. 使用非持久禁用语义，不能主动要求跨重启保持禁用；
4. `CR_NEED_RESTART` 视为失败，立即回滚，不提示“已成功”；
5. 禁用后轮询目标 devnode 状态和显示拓扑，设置明确超时；
6. 启用时使用事务保存的 instance ID 重新定位节点，禁止“启用所有 Monitor”；
7. 所有 Configuration Manager 返回码必须翻译成可诊断错误。

设备状态变化可能使旧的 `DEVINST`、CCD target ID 或 NVIDIA display ID 失效。禁用前保存稳定身份，禁用后对仍需使用的临时标识重新验证。

## 7. 推荐事务与状态机

这条路线不能依赖 Rust `Drop` 完成唯一恢复。`Drop` 无法覆盖进程被终止、系统崩溃或驱动重启，也无法把恢复失败返回给 UI。应采用显式状态机、持久化 journal 和外部恢复守护。

### 7.1 状态

```text
Idle
  -> Preflighted
  -> SnapshotPersisted
  -> MonitorDisabled
  -> CustomModeTrial
  -> CustomModeSaved
  -> ResolutionApplied
  -> GameActive
  -> Restoring
  -> Idle

任意中间状态失败
  -> Restoring
  -> Idle 或 RecoveryRequired
```

状态转换必须先把“下一步需要怎样撤销”持久化，再执行有副作用的调用。例如在禁用 Monitor 之前，journal 已包含原 instance ID、原启用状态和恢复动作。

### 7.2 应用流程

1. 获取进程内互斥锁，确认不存在未完成事务；
2. 检查管理员能力、NVIDIA 驱动和支持范围；
3. 精确绑定 CCD target、Monitor devnode、GDI device 与 NVIDIA display ID；
4. 保存完整拓扑、显示模式、Monitor 状态和 custom mode 清单；
5. 原子写入 `SnapshotPersisted` journal；
6. 启动独立恢复守护并取得就绪确认；
7. 禁用目标 Monitor devnode；
8. 验证显示路径仍活动，若消失则立即启用并终止；
9. 生成包含精确刷新率的 custom timing；
10. 通过 NVAPI 试用并验证实际模式；
11. 保存 custom display，确认重新枚举后可见；
12. 必要时对绑定的 GDI device 执行 `CDS_TEST` 后切换；
13. 调用现有 GPU 全屏缩放路径；
14. 改写游戏 ini，记录 `ResolutionApplied`；
15. 启动或等待游戏。

ini 与显示事务的顺序需要在 PoC 后固定。建议优先确保显示路线成功，再改写 ini；这样显示失败不会留下已经改写的游戏配置。若 ini 写入失败，则显示事务必须回滚。

### 7.3 恢复流程

恢复必须尽力完成所有独立步骤并聚合错误，延续 `src/monitor.rs` 当前“配置恢复失败也仍然恢复桌面分辨率”的原则：

1. 恢复所有 `.valbak` 配置；
2. 切换到原始显示器能够接受的安全/原始模式；
3. 删除本事务创建的 custom display；
4. 使用保存的 instance ID 启用原 Monitor devnode；
5. 等待 PnP 与显示拓扑稳定；
6. 重新解析目标身份；
7. 用保存的 CCD/DEVMODE 快照恢复拓扑、分辨率、精确刷新率、旋转和位置；
8. 验证实际状态与快照一致；
9. 仅在全部关键状态恢复后删除 journal 并退出守护。

启用 Monitor 后 Windows 可能自动改变分辨率，因此“启用之后再次恢复并验证模式”不能省略。

### 7.4 Monitor 应保持禁用多久

有两种可能的硬件行为：

- 模式保存后重新启用 Monitor，custom display 仍存在：应立即重新启用，把禁用窗口缩到最短；
- 重新启用后模式被 EDID/驱动过滤：只能在游戏会话期间保持禁用，退出时再恢复。

不能在产品代码中边失败边猜测并动态切换这两种策略。PoC 应在支持矩阵上得到明确结论，再为被支持环境固定一种生命周期；其他行为直接判为不支持。

## 8. 持久化恢复 journal

建议文件：`%APPDATA%\valstretch\display-transaction.json`。

最少字段：

```json
{
  "schema_version": 1,
  "transaction_id": "uuid",
  "phase": "monitor_disabled",
  "created_at": "RFC3339 timestamp",
  "target": {
    "gdi_name": "\\\\.\\DISPLAY1",
    "monitor_instance_id": "DISPLAY\\...",
    "monitor_device_path": "\\\\?\\DISPLAY#...",
    "adapter_luid": "...",
    "source_id": 0,
    "target_id": 1,
    "nvidia_display_id": 1234
  },
  "original_monitor_enabled": true,
  "original_mode": {
    "width": 1920,
    "height": 1080,
    "refresh_numerator": 240000,
    "refresh_denominator": 1001
  },
  "custom_mode": {
    "width": 1440,
    "height": 1080,
    "refresh_numerator": 240000,
    "refresh_denominator": 1001,
    "timing_fingerprint": "...",
    "created_by_us": true
  }
}
```

示例只展示核心字段，实际还要保存完整恢复所需的 topology/mode 信息。journal 应使用临时文件写入、刷新后原子替换。不能在副作用发生后才补写状态。

程序启动时若发现非 `Idle` journal，必须先进入恢复界面。恢复完成前禁止开启新的显示事务，也不能静默忽略旧 journal。

## 9. 提权与恢复守护

禁用 PnP 设备通常需要管理员权限，而当前 GUI 没有理由在所有运行期间保持高权限。

推荐产品形态是同一可执行文件的受限 helper 子命令或独立 helper：

- GUI 明确展示即将禁用的显示器和风险；
- 用户确认后通过 `runas` 启动 helper；
- helper 参数只接受固定动作和事务 ID，不接受任意设备实例 ID/命令行拼接；
- GUI 与 helper 通过带随机 nonce、受当前用户 ACL 保护的命名管道通信；
- helper 在单实例检查前识别专用参数，避免被主 GUI 的单实例逻辑提前退出；
- helper/守护在 GUI 异常退出、心跳超时或用户按恢复热键时执行 journal 恢复。

PoC 阶段可以使用显式管理员终端运行的独立 CLI，但不能把“请手动在设备管理器里恢复”作为产品的正常恢复机制。

恢复守护是可见的安全护栏：启用实验路线前必须向用户说明超时、热键和恢复内容，并允许用户取消本次操作。若守护无法启动，路线不得继续。

## 10. 建议模块边界

不要把全部逻辑继续堆入 `src/display.rs`、`src/scaling.rs` 或进程监控模块。

建议拆分为：

| 模块 | 职责 |
|---|---|
| `display.rs` | GDI/CCD 模式读取、测试、切换和完整快照恢复 |
| `monitor_device.rs` | Monitor interface 枚举、目标映射、devnode 禁用/启用 |
| `custom_resolution.rs` | NVAPI custom display timing、try/save/delete 与枚举 |
| `display_transaction.rs` | 状态机、journal、恢复顺序、错误聚合 |
| `scaling.rs` | 保持现有 NVIDIA 全屏缩放和 override 职责 |
| `monitor.rs` | 只根据游戏进程事件驱动 display transaction，不直接操作 PnP/NVAPI |
| `main.rs` | UI 回调、用户确认、提权和事件展示 |

核心数据类型可以是：

```rust
struct DisplayTargetIdentity { /* CCD + PnP + NVIDIA IDs */ }
struct DisplayModeSnapshot { /* topology + exact mode */ }
struct CustomModeSpec { /* size + rational refresh + timing */ }
struct DisplayTransactionSnapshot { /* identity + original state + ownership */ }

enum ResolutionRoute {
    ExistingMode,
    MonitorDisabledCustomMode,
}
```

`ResolutionRoute` 必须是用户明确选择并持久化的策略。`MonitorDisabledCustomMode` 失败时返回错误并恢复，不能自动调用 `ExistingMode` 冒充成功。

事务编排应依赖可注入的窄接口，单元测试使用 `#[cfg(test)]` 测试实现；生产路径不提供 mock 或“假成功”实现。

## 11. 设置与 UI 影响

如果 PoC 通过，预计至少新增以下设置：

- 分辨率路线：已有模式 / 禁用 Monitor 后创建 custom mode；
- 是否已确认实验路线风险；
- 目标刷新率策略：首版固定为继承当前精确刷新率；
- 恢复守护超时。

新增字段需要同步 `Settings`、`Default`、`load_from_path`、未知字段拒绝测试、Slint 属性和 `current_settings()`。新增 i18n key 时必须同时在 `zh-CN.toml` 与 `en.toml` 添加相同 key 集合。

UI 应显示：

- 将被操作的显示器名称、当前分辨率和刷新率；
- 是否需要管理员权限；
- custom mode 的完整宽高与刷新率；
- 自动恢复倒计时与立即恢复按钮；
- 失败阶段、原始 API 返回码和人工恢复指引。

## 12. 主要风险

| 风险 | 严重度 | 处理原则 |
|---|---:|---|
| 禁错 Monitor 或禁用 GPU adapter | 极高 | CCD/interface/devnode 三重映射；验证设备类；禁止按枚举序号选择 |
| 禁用后活动显示路径消失或黑屏 | 极高 | 禁用前启动外部守护；短超时；立即按 instance ID 启用 |
| 自定义 timing 超出链路能力 | 极高 | 继承精确刷新率；NVAPI trial；读取实际模式验证；不跳过错误 |
| 恢复后刷新率降到 60 Hz | 高 | 保存 rational refresh 和完整 mode；启用设备后再次恢复并校验 |
| 删除用户原有 custom mode | 高 | 操作前枚举；保存 fingerprint 和 ownership；只删除本事务创建项 |
| 进程被杀后 Monitor 保持禁用 | 高 | 非持久禁用、持久 journal、独立恢复守护、下次启动优先恢复 |
| 多显示器拓扑发生变化 | 高 | 事务期间监听显示变化；身份失配立即进入恢复，不重新猜目标 |
| 驱动重启使 NV display ID 失效 | 高 | 保留 PnP instance ID；每个阶段重新验证临时 ID；删除时按 fingerprint |
| 管理员 helper 被滥用 | 高 | 固定 verb、参数校验、受限 IPC、事务 nonce，不接受任意命令 |
| 睡眠/热插拔中断事务 | 高 | 实验路线运行时监听电源和设备事件；先恢复或明确阻止进入新阶段 |
| Vanguard/驱动策略变化 | 中 | 不注入游戏、不写游戏进程；只用系统/驱动 API；不承诺反作弊兼容性 |

## 13. 测试方案

### 13.1 纯逻辑单元测试

- 状态机只允许合法转换；
- 每个失败阶段生成正确的逆序恢复计划；
- 配置恢复失败时仍执行显示、custom mode 和 devnode 恢复；
- 精确刷新率在序列化后不丢失；
- 已存在模式不会被标记为本事务所有；
- target identity 不一致时拒绝继续；
- journal 只有在验证恢复完成后才删除；
- 多个恢复错误被完整聚合而非覆盖。

### 13.2 Windows 集成测试

集成测试默认 `#[ignore]`，需要管理员权限和专用测试机：

- 只读枚举：CCD target 能稳定映射到 Monitor devnode 和 NVIDIA display ID；
- 禁用/启用：15 秒守护下恢复同一 devnode；
- custom mode：try、save、枚举、delete 后驱动状态回到原值；
- 完整事务：应用后恢复分辨率、刷新率、拓扑和 Monitor 状态；
- 故障注入：在每个阶段强制退出，再由 journal 恢复；
- 重启/驱动重置后处理过期临时 ID。

### 13.3 手工矩阵

至少覆盖：

- HDMI 与 DisplayPort；
- 60/120/144/165/240 Hz；
- 单显示器与双显示器扩展模式；
- 不同 NVIDIA 驱动主版本；
- 独显台式机与明确拒绝的混合显卡笔记本；
- 游戏正常退出、崩溃、程序退出、程序被终止、睡眠和显示器热插拔。

任何测试都要记录禁用前后 `QueryDisplayConfig`、Monitor devnode、NVAPI display ID、自定义模式列表和实际刷新率，不能只凭“屏幕看起来拉伸了”判断成功。

## 14. 分阶段实施建议

### 阶段 0：复现与采样

在目标机器上人工复现用户描述的完整步骤，记录：

- 禁用的确切设备节点；
- 使用哪个工具/API 创建模式；
- Monitor 是否在游戏期间保持禁用；
- 创建前后的 EDID、模式列表和刷新率；
- 恢复所需的准确顺序。

### 阶段 1：只读探针

编写 Windows CLI，只枚举并打印 CCD、Monitor PnP 和 NVIDIA display 的映射，不做任何写操作。

通过条件：目标身份在多次枚举和显示设置页面开关后保持可关联。

### 阶段 2：Monitor 禁用 PoC

增加显式管理员检查和 15 秒外部守护，只测试禁用/启用，不创建模式。

通过条件：输出保持可用或能由守护可靠恢复；原分辨率、刷新率和拓扑完全恢复。

### 阶段 3：NVAPI custom display PoC

测试 timing 生成、trial、save、重新枚举和 delete，暂不启动游戏。

通过条件：目标模式以当前精确刷新率工作，删除后没有残留，用户原有模式不受影响。

### 阶段 4：事务与崩溃恢复

实现 journal、状态机、错误聚合和故障注入。先覆盖手动 CLI，再考虑 GUI。

通过条件：在每个副作用阶段终止主进程，守护或下次启动均能恢复。

### 阶段 5：产品集成

先接入手动模式并标记实验性；稳定后再接自动监控。自动模式会在每次游戏启动/退出时触发设备变更，风险和闪屏频率都更高，不应与手动模式同时首发。

## 15. Go / No-Go 标准

满足以下全部条件才进入产品实现：

- 目标 Windows 显示路径能无歧义映射到 Monitor devnode 与 NVIDIA display ID；
- 禁用后显示输出和 NVAPI custom display 调用可控；
- 目标分辨率能保持原精确刷新率，不出现暗降刷新率；
- Monitor 可以在确定的生命周期点恢复，且不需要重启；
- custom mode 可验证、可删除，不影响用户已有模式；
- 主进程在任意阶段退出后仍可恢复；
- 多显示器、混合显卡等不支持环境能在任何副作用前被准确拒绝；
- 不依赖控制面板 UI 自动化、私有注册表键或静默 fallback。

出现以下任一情况则暂停该路线：

- 必须禁用 NVIDIA Display Adapter 而不是 Monitor；
- 必须重启系统才能启用 Monitor 或清除模式；
- NVAPI 只能通过未验证的私有接口创建模式；
- 无法确认要删除的模式是否由 ValStretch 创建；
- 看门狗无法在主 GUI 之外可靠执行恢复。

## 16. 预计依赖变化

Windows bindings 预计需要在现有 `windows` crate features 上增加设备枚举/显示配置相关 feature，例如：

- `Win32_Devices_DeviceAndDriverInstallation`；
- `Win32_Devices_Display`。

最终 feature 名称应以当前锁定的 `windows 0.62` 生成绑定为准。NVAPI custom display 部分应优先从官方 SDK 固化必要的 C ABI 定义和版本检查；不要引入 GPU 渲染 feature。本路线只操作显示配置，不改变项目“Slint 固定软件渲染”的约束。

## 17. 参考资料

- Microsoft Learn：[`QueryDisplayConfig`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-querydisplayconfig)
- Microsoft Learn：[`DisplayConfigGetDeviceInfo`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-displayconfiggetdeviceinfo)
- Microsoft Learn：[`ChangeDisplaySettingsExW`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-changedisplaysettingsexw)
- Microsoft Learn：[`SetupDiGetClassDevsW`](https://learn.microsoft.com/windows/win32/api/setupapi/nf-setupapi-setupdigetclassdevsw)
- Microsoft Learn：[`CM_Disable_DevNode`](https://learn.microsoft.com/windows/win32/api/cfgmgr32/nf-cfgmgr32-cm_disable_devnode)
- Microsoft Learn：[`CM_Enable_DevNode`](https://learn.microsoft.com/windows/win32/api/cfgmgr32/nf-cfgmgr32-cm_enable_devnode)
- NVIDIA Developer：[`NVAPI`](https://developer.nvidia.com/nvapi)，custom display 的最终 ABI 与调用约束以所选 SDK 版本中的 `nvapi.h` 为准。

## 18. 建议的下一步

下一步不应直接改 GUI 或自动监控，而应先实现“阶段 1：只读探针”。它能在零显示副作用的前提下验证最关键的身份映射，并为后续禁用 PoC 输出可审计的设备信息。
