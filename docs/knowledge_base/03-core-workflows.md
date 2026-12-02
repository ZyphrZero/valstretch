# 核心流程

## 1. 启动与恢复

启动阶段首先区分常规应用和内部 helper。三个恢复 watchdog 参数为：

- 旧 cfg/ini 事务：`--valstretch-legacy-route-watchdog`
- 手动事务：`--valstretch-internal-monitor-watchdog`
- 自动事务：`--valstretch-monitor-auto-watchdog`

恢复 helper 不进入 GUI；`--export-diagnostics <目标.zip>` 也在单实例锁和恢复之前独立处理，只导出报告。常规启动才执行以下流程。

```mermaid
flowchart TD
    A[进程启动] --> B{内部 helper 参数?}
    B -->|旧 cfg watchdog| C[等待父进程并恢复精确 INI 列表 + 桌面分辨率]
    B -->|手动 watchdog| D[等待父进程并恢复手动 Monitor journal]
    B -->|自动 watchdog| E[等待父进程并恢复 Monitor + 完整桌面模式]
    B -->|否| F[单实例检查]
    F --> G[初始化日志与启动诊断]
    G --> J[恢复遗留旧 cfg/ini journal]
    J --> H[严格加载 settings.json]
    H -->|无效且用户确认| I[隔离为 .invalid-* 并创建全新默认文件]
    H -->|有效| K[初始化软件渲染、字体和 UI]
    I --> K
    K --> L[恢复遗留 Monitor 自动/手动事务]
    L --> M[初始化托盘/快捷键/窗口能力]
    M -->|Explorer 未就绪| N[有限重试托盘注册]
    M --> O[进入 Slint event loop]
    N --> O
```

遗留事务恢复失败时不能删除 journal 或继续宣称环境已恢复。错误必须保留 journal 路径、具体设备/模式错误和下一步操作。

## 2. 配置目录发现

### 国服

`config::discover_cn_install_root()` 在 Windows 固定盘和可移动盘根目录并发广度优先搜索，限制在根目录五层内，支持：

```text
Tencent Games\VALORANT\live
WeGameApps\rail_apps\无畏契约(2001715)\live
WeGameApps\rail_apps\VALORANT(2001715)\live
```

搜索跳过符号链接和 reparse point，避免目录环、跨挂载扩张和不可控扫描。任一磁盘命中会通知其他扫描线程停止。

### 国际服

国际服通常不需要搜索安装盘，配置根固定从当前用户的 `%LOCALAPPDATA%\VALORANT` 推导。配置文件位于其 `Saved\Config` 层级中。

### 传统路线的运行进程判区服

传统 cfg 自动路线使用 `ProcessWatcher` 枚举 `VALORANT-Win64-Shipping.exe`。安装路径是区服证据之一，并用于解析国服所需的 `live_root`。已知布局包括：

- `Tencent Games\VALORANT\live`：国服。
- `WeGameApps\VALORANT\live`：国服兼容布局。
- 祖先目录中固定应用 ID `无畏契约(2001715)\live` 或 `VALORANT(2001715)\live`：国服。
- `Riot Games\VALORANT\live`：国际服。

两条路线均不按已保存目录猜测区服。综合进程证据后仍无法确认区服，传统路线报错；Monitor 路线跳过 cfg 协作，不影响显示事务。

## 3. 传统路线：手动应用

适用条件：`resolution_route = 0`、主页手动操作。

```text
选择当前手动区服
  -> 根据该区服路径调用 find_ini_files
  -> 校验目标宽高
  -> 对每个文件 create_backup（已有备份不覆盖）
  -> apply_stretched 幂等改写
  -> 读取当前桌面分辨率
  -> ChangeDisplaySettingsEx 切换目标宽高
  -> 尝试设置 GPU 全屏缩放
  -> 分别报告 INI、分辨率和缩放结果
```

`.valbak` 永远保留第一次应用前的原始配置，而不是每次覆盖为上一次已拉伸状态。INI 已成功但桌面切换失败时，UI 必须明确说明部分成功，不能把整个操作显示为成功，也不能偷偷恢复 INI 来掩盖根因。

配置文件写入前会统一检查文件和所需父目录的写入条件。只读、Windows 拒绝访问和其他 I/O 失败在 UI 中按「对象清单 / 原因 / 处理步骤 / 技术详情」分层展示；完整错误链单独写入日志。任一 INI 写入失败时，即使后续桌面分辨率切换成功，最终 Toast 仍保持错误状态，不得被成功提示覆盖。

### 改写字段

`config::apply_stretched()` 的目标值如下。传统路线不像 Monitor 路线那样把既有键的查找限定在 ShooterGame 节内。

```ini
ResolutionSizeX=<width>
ResolutionSizeY=<height>
LastUserConfirmedResolutionSizeX=<width>
LastUserConfirmedResolutionSizeY=<height>
WindowPosX=0
WindowPosY=0
bShouldLetterbox=False
bLastConfirmedShouldLetterbox=False
bUseDynamicResolution=False
LastConfirmedFullscreenMode=2
PreferredFullscreenMode=2
FullscreenMode=2
```

已有键更新全文件中首个精确同名赋值；普通缺失键优先插入 `[/Script/Engine.GameUserSettings]`，该节不存在则追加。`FullscreenMode` 缺失时优先插在 `HDRDisplayOutputNits` 后。函数保留原换行风格，重复应用不会继续增加相同键。

## 4. 传统路线：手动恢复

```text
重新定位当前区服的生效 INI
  -> 对每个文件查找 <ini>.valbak
  -> 有备份则恢复，无备份则计数跳过
  -> 若当前会话保存了原桌面分辨率，则尝试恢复
  -> 汇总恢复、跳过和失败数量
```

手动恢复和自动恢复的桌面原分辨率来源不同。自动流程将其保存在当前内存 `AppliedState`；传统手动 UI 只恢复其明确记录到的状态，不应借用 `manual-display-state.json`，后者属于路线 1。

从 `.valbak` 覆盖只读目标或被 Windows 拒绝访问时复用同一配置访问错误格式。完整恢复错误写入日志；只要任一配置文件恢复失败，手动恢复的最终 Toast 必须保持错误状态，同时仍尽力恢复其他文件和已记录的桌面分辨率。保存的原桌面分辨率只能在精确恢复成功后清除；恢复失败时必须保留，使用户按提示处理后从同一按钮真正重试。

## 5. 传统路线：自动模式

入口：`main.rs::set_auto_mode()` 创建 `MonitorConfig` 并启动 `Monitor::start()`。

```mermaid
stateDiagram-v2
    [*] --> Waiting
    Waiting --> Applying: 发现新游戏 PID 且区服/配置有效
    Applying --> Active: INI 备份改写与桌面切换成功
    Applying --> Waiting: 应用失败并报告
    Active --> Restoring: 同一 PID 退出
    Restoring --> Waiting: 尽力恢复完成
    Waiting --> Stopping: 用户关闭自动模式
    Active --> Stopping: 用户关闭/应用退出
    Stopping --> [*]: 清理恢复后 join
```

每局处理：

1. `ProcessWatcher` 发现游戏。
2. 根据进程证据确认区服。国服必须取得该进程的 `live_root`；国际服使用设置中的本地配置根。
3. 确认有效 INI 列表并打开该 PID 的退出等待句柄。
4. 保存原桌面分辨率、写 journal、启动 watchdog；读取原桌面失败不会改动 INI。
5. 逐个登记已尝试路径，再备份并改写对应 INI。
6. 切换目标桌面分辨率；应用失败则尽力恢复已尝试文件和桌面。
7. 应用成功后尝试 GPU 全屏缩放，等待同一 PID 退出。
8. PID 退出后恢复所有 INI 和桌面分辨率。

停止 `Monitor` 会设置 stop flag 并 `join`。线程在退出前仍执行活动状态清理，因此调用方不能丢弃句柄后立即改写同一状态域。

自动恢复会继续尝试全部 INI 和桌面分辨率，并以带类型的错误链聚合失败。若其中包含只读或拒绝访问，UI 选择该配置访问错误作为用户提示主因，其他恢复错误和完整上下文保留在日志；不得在聚合时提前扁平化为一段字符串，否则会丢失对象分类并重新把内部调用链塞回 Toast。

## 6. 路线 1：驱动模式目录刷新

入口：`driver_modes::enumerate_primary_modes()`。

```text
探测活动主显示路径
  -> 精确识别 GPU vendor、GDI source 和厂商映射
  -> 打开 NVIDIA 或 AMD backend session
  -> 枚举厂商 custom catalog
  -> 枚举 Windows 可测试模式用于精确查重/应用
  -> 加载 ValStretch registry
  -> 按厂商和显示源归属对账（优先物理路径，任一侧缺失才比较 GDI 名）
  -> 合并已登记的驱动既有模式
  -> 应用持久化排序
  -> 读取当前活动模式并标记 active
  -> 返回 DriverModeCatalog
```

Windows/PC 模式不会被全量展示。只有用户选择创建时发现已有精确模式并完成登记的项，才作为“驱动已有”进入目录。

模式 ID 由 `ModeIdentity` 生成，与显示源的归属键分开。不能用宽高或可变的 `DISPLAYn` 编号代替模式 ID。

## 7. 路线 1：创建模式

用户可同时选择三个预设和一个自定义项：

- `1440x1080`
- `1280x960`
- `1920x1440`
- 自定义宽、高和 `1..=1000Hz` 整数刷新率

预设使用当前主显示器刷新率。批量入口 `driver_modes::create_primary_modes()` 执行：

1. 校验请求和重复项。
2. 解析当前主显示和 vendor backend。
3. 对每项检查 Windows 是否已有精确可应用模式。
4. 创建或登记前必须能取得物理 Monitor 路径。因此手动流程先在设备启用时准备好所有模式，再禁用设备、应用已有项。
5. 已有精确 Windows 模式通过验证后只登记，不重复创建；缺少的模式走相应 NVIDIA/AMD 后端。
6. 核对厂商返回的模式身份和发布状态；列表中有记录不等于 Windows 已成功应用。各后端的发布差异见[Windows 与驱动](07-windows-and-drivers.md)。
7. 将本次新建模式写入所有权 registry。
8. 任一项失败时逆序删除本批已创建项；不删除操作前存在或复用的模式。

创建模式是持久操作，退出应用不会删除。

## 8. 路线 1：手动 Monitor 事务

入口：`monitor_disable_route::disable_all_monitors()`。

```mermaid
flowchart TD
    A[枚举 present Monitor] --> B[校验状态且至少一个 started]
    B --> C[写 Prepared journal]
    C --> D[启动独立 watchdog 并确认 ready]
    D --> E[逐个禁用原本 started 的 Monitor]
    E --> F[成功后持久化 Active]
    F --> G[ActiveMonitorDisableRoute]
    G --> H{恢复触发}
    H -->|用户开启| I[逆序启用]
    H -->|退出/Drop| I
    H -->|主进程崩溃| J[watchdog 逆序启用]
    I --> K{全部成功?}
    J --> K
    K -->|是| L[删除 journal]
    K -->|否| M[保留 journal 并聚合错误]
```

批量禁用先记录所有 present Monitor 的原状态，不应顺带启用原先已停用的设备。**手动**面板的逐设备操作会把明确选择的新状态写入手动事务的恢复目标；不要与自动事务中不可变的原始快照混用。两者均不能用“启用设备”代替桌面模式恢复。

`ActiveMonitorDisableRoute` 的 transaction ID 还用于限制手动桌面模式切换：只有当前进程确实持有同一 `Active` journal 时，才允许在 Monitor 已禁用状态下切换模式。

## 9. 路线 1：手动桌面模式

入口：`manual_display_state::switch_primary_mode(mode_id, active_transaction_id)`。

首次切换时：

1. 精确解析稳定模式 ID。
2. 校验手动 Monitor journal 是否允许本次操作。
3. 读取目标 GDI 设备的完整 `DisplayModeSnapshot`。
4. 写入 `manual-display-state.json`。
5. 必要时发布厂商驱动自定义模式到 Windows 目录。
6. 精确应用目标模式并回读验证。

后续切换只改变当前模式，不覆盖首次快照。只有 `restore_saved_original()` 在用户点击“恢复原始分辨率”时恢复完整快照并清理状态文件。

以下操作都不会自动恢复手动桌面快照：

- 启用 Monitor。
- 关闭应用。
- Watchdog 恢复 Monitor。
- 创建、删除或重排其他模式。

这是有意的产品边界，避免应用退出时突然改变用户已选择的桌面模式。

## 10. 路线 1：模式快捷键

快捷键绑定持久化为稳定模式 ID。运行时由原生托盘的 message-only window 注册和处理 `WM_HOTKEY`。

支持：

- `A-Z`
- 主键盘 `0-9`
- `F1-F24`
- 常用 OEM 标点
- `Ctrl`、`Alt`、`Shift`、`Win` 的组合，也允许无修饰键

注册统一附加 `MOD_NOREPEAT`。热键触发与 UI “应用”按钮走同一个 `manual_display_state::switch_primary_mode()`，因此拥有相同的 journal 校验、原模式快照和精确模式验证。

绑定集合更新是事务性的：新集合任一组合注册失败时撤销新注册并恢复旧集合，只有运行时注册成功后才持久化。模式暂时不在当前目录时保留磁盘绑定但不注册；模式再次出现后恢复注册。

## 11. Monitor 自动：开启前预检

适用条件：`resolution_route = 1`、`mode = 0`、用户开启 `auto_mode`。

同步预检按以下边界执行：

1. 配置对象字段有效：稳定目标 ID、轮询间隔、引导延迟；区服从运行中的进程证据判定，配置目录可以为空。
2. 当前进程具有管理员权限。
3. 若存在遗留 Monitor 自动 journal，先调用与启动恢复相同的恢复入口：成功时删除 journal 并继续，失败时保留 journal、报告具体恢复错误并阻止开启。
4. 不存在冲突的手动 Monitor journal 或手动桌面状态；能由当前句柄恢复的手动事务先完成恢复。
5. 稳定目标 ID 能在当前主显示器模式目录精确解析。
6. 创建或复用 `1280x882`，重新解析目标；两者必须在同一显示源，能精确应用。
7. 从当前活动显示路径捕获唯一的物理 Monitor 接口路径和实例 ID，将最终模式目录交给 UI，等待游戏。这里不写游戏 cfg。

目标无效时不会按 `Settings.width/height` 猜测替代项。用户必须重新创建需要的模式并点击“设为目标”。

遗留自动 journal 不是永久阻塞条件，也不能仅凭文件存在直接失败。未提权时恢复不会开始，错误应要求用户以管理员身份重启；已提权时每次重新开启自动模式都可显式重试恢复。只有完整恢复 Monitor 和原桌面模式后，journal 才会被删除并继续其余预检。

## 12. Monitor 自动：单局事务

状态机对同一精确 PID 执行：

```mermaid
stateDiagram-v2
    [*] --> Rechecking
    Rechecking --> WaitingForGameWindow: 目标复检通过（区服未知/冲突时跳过 cfg）
    WaitingForGameWindow --> DisablingMonitors: 窗口可见且尺寸稳定
    DisablingMonitors --> SwitchingGuideMode: 全部目标 Monitor 已禁用
    SwitchingGuideMode --> WaitingForGuideWindow: 1280x882 精确应用成功
    WaitingForGuideWindow --> WaitingForGuideDelay: 客户区连续 3 次为 1280x882，模式仍匹配（DWM 不可用仅警告）
    WaitingForGuideDelay --> SwitchingTargetMode: 延迟完成且游戏仍运行
    SwitchingTargetMode --> Active: 目标模式精确应用成功
    Active --> Restoring: PID 退出或用户停止
    Rechecking --> FailedForPid: 可恢复失败
    Rechecking --> Fatal: 显示源或模式复查失败
    WaitingForGameWindow --> Restoring: 超时、PID 退出或停止
    DisablingMonitors --> Restoring: 任一步失败
    SwitchingGuideMode --> Restoring: 任一步失败
    WaitingForGuideWindow --> Restoring: 任一步失败
    WaitingForGuideDelay --> Restoring: PID 退出或停止
    SwitchingTargetMode --> Restoring: 任一步失败
    Restoring --> Waiting: 全部恢复成功
    Restoring --> Fatal: 恢复不完整，保留 journal
    FailedForPid --> Waiting: 失败 PID 退出
```

### 事务准备

处理 PID 时综合路径、父进程、签名和网络线索判断区服：

- 国服优先使用进程路径解析出的 `live_root`，否则使用高级设置中的国服配置根（若提供）。
- 国际服使用已配置的 `%LOCALAPPDATA%\VALORANT` 根（若提供）。
- 区服未知或证据冲突时不选用任何配置根，本 PID 仍可继续显示事务，并发出配置警告。

关闭「允许修改 cfg」时跳过配置协作；开启后才对已识别区服尽力检查、修复并复检。随后复核模式和物理显示源。改变显示状态前读取完整原桌面模式，枚举全部 present Monitor；若有设备未启动，本局在创建 journal 前停止。

### Journal 与 watchdog

`monitor-disable-auto-transaction.json` 至少记录：

- `schema_version = 2` 和 transaction ID。
- 当前 phase 和游戏 PID。
- Monitor 原始状态列表。
- 完整原始 `DisplayModeSnapshot` 及 `display_source`（Monitor 接口路径和实例 ID）。
- 精确引导模式和目标模式。

每个阶段使用同目录临时文件、flush 和 `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` 原子更新。仅对 `ACCESS_DENIED`、`SHARING_VIOLATION` 和 `LOCK_VIOLATION` 做最长 2 秒的条件重试；其他错误立即进入恢复。

### 窗口门禁

状态机不会在看到进程后立刻禁用 Monitor。它先等待该 PID 创建可见、非最小化且客户区至少 `640x480` 的稳定顶层窗口，最多 60 秒。

引导模式应用后，再等待客户区连续三次精确为 `1280x882`，轮询间隔 50ms、最长 15 秒。满足后尝试执行 `DwmFlush` 并重新读取 Windows 模式，确认设备、宽高、色深和刷新率仍匹配，才开始用户配置的引导停留时间。`DWM_E_COMPOSITIONDISABLED (0x80263001)` 只记录警告并继续，因为禁用 Monitor 后桌面合成可能短暂不可用；其他 DWM 错误仍会阻止后续目标切换。

### 目标模式与恢复

引导停留默认 3000ms，允许 `100..=30000ms`。等待期间持续检查 PID 和 stop flag。目标切换不使用同尺寸、不同刷新率或其他显示源 fallback。

恢复固定为：

```text
journal.phase = Restoring 并持久化
  -> 逆序启用 Monitor，单项失败仍继续
  -> 始终尝试恢复完整原桌面模式
  -> 聚合全部错误
  -> 全部成功才删除 journal
```

恢复按 journal 的 `display_source` 定位当前 GDI 编号，不查模式登记表。恢复回读允许驱动规范化 `dmDisplayFixedOutput`，也接受 Windows 的相邻整数刷新率别名（例如 `239/240 Hz`）；这不是为用户目标另选相邻刷新率。其他快照字段仍须匹配。

## 13. Monitor 自动：配置永久固化

仅在用户允许修改 cfg 时，按所选窗口模式和填充选项维护三个游戏字段。单局开始前检查；确认游戏退出、没有其他游戏 PID 且显示恢复成功后才再次写入，避免游戏退出保存覆盖用户选择。配置不可用只告警，不阻止显示事务。不创建 `.valbak`，也不在退出时撤销已写入的值。字段与区服文件选择见 [Monitor 自动模式合同](11-monitor-auto-contract.md)。

## 14. 路线与操作锁定

Monitor 自动开启后，以下入口必须锁定直到线程停止并完成恢复：

- 区服目录与配置路径。
- 分辨率路线和自动/手动视图。
- 创建、删除、排序、刷新、应用驱动模式。
- 自动目标重选。
- 模式快捷键编辑。
- 手动原分辨率恢复。

逐设备 Monitor 面板例外：自动事务在 `Active` 阶段允许临时切换快照内的设备，不改变退出恢复目标。回到等待下一局时，模式列表仍锁定；须关闭自动开关才可编辑。Rust 回调与 UI 均须检查状态。

## 15. 正常退出

退出入口统一执行：

1. 停止活动自动 monitor 并等待其恢复完成。
2. 恢复当前进程持有的手动 Monitor 事务。
3. 注销全部全局快捷键并结束托盘线程。
4. 退出事件循环；若传统手动路线保存了会话内桌面宽高，再尝试切回。设置和 Windows 自启动在相应操作时同步，并非退出时统一应用。

手动桌面快照、自定义模式、模式排序、快捷键磁盘绑定和 NVIDIA override 都是持久状态，不在正常退出时自动回滚。

## 16. 失败语义

| 失败位置 | 应用行为 |
|---|---|
| Monitor 自动区服证据未知/冲突、配置目录缺失或配置只读 | 记录证据/对象和处理步骤警告；跳过 cfg 协作但继续 Monitor/桌面事务。传统 cfg 路线仍对未知进程布局明确失败 |
| 传统 INI 改写部分失败 | 报告具体文件，不伪造完整成功 |
| 传统恢复某 INI 失败 | 继续恢复其他 INI，并始终尝试桌面分辨率 |
| 模式创建批次中途失败 | 逆序删除本批新建项，保留既有/复用项 |
| Monitor 自动应用失败 | 立即完整恢复，失败 PID 退出前不重试 |
| Monitor/桌面恢复不完整 | 保留 journal，自动模式进入 fatal/blocked |
| 驱动缩放写入失败 | 回滚对应 UI 控件，保留原驱动状态并报告 |
| 全局快捷键新集合注册失败 | 恢复旧注册集合，不覆盖旧持久化绑定 |
| 性能优化应用失败 | 保留已经成功写入的项目，不回滚；刷新实际状态并指导再次拨动对应开关 |

所有错误出口都应复用与根因一致的引导文案。预检、执行、日志和 Toast 不应对同一错误给出互相矛盾的操作建议。

## 17. 性能优化即时应用

性能页不参与应用启动或退出恢复，只响应用户显式拨动开关：

```text
option + enabled
    -> 只写入该项目目标值 -> 精确复检 -> 查询完整状态
    -> active / selected 状态同步 UI
```

Windows 当前状态和当前操作目标是两个不同状态域。每次只写入被拨动的项目；部分写入失败时不回滚已经成功写入的项目。完整注册表路径、失败语义和测试矩阵见 [Windows 性能优化子系统](12-performance-optimization.md)。
