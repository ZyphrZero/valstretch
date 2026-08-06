# Monitor 自动模式现行合同

> 状态：代码已实现，Windows 游戏与 Monitor 硬件流程待实机验收
>
> 适用范围：`resolution_route = 1`、`mode = 0`
>
> 实现模块：`src/monitor_disable_auto.rs`

本文档记录禁用 Monitor 路线自动模式的现行行为、事务边界、恢复顺序和验收标准。共享实现细节见 [`../technical.md`](../technical.md)，模块和数据导航见本目录的[模块参考](04-module-reference.md)与[数据和配置](05-data-and-configuration.md)。

## 1. 固定运行顺序

自动模式不要求用户选择区服。它从实际启动的 `VALORANT-Win64-Shipping.exe` 路径识别区服，并对同一个精确 PID 执行：

```text
检测到游戏进程并从路径识别区服
-> 保存原始桌面显示模式
-> 禁用 Monitor 设备
-> 精确切换并验证 1280x882 引导模式
-> 精确切换并验证用户选择的目标模式
-> 等待该 PID 退出
-> 逆序启用 Monitor 设备
-> 恢复原始桌面显示模式
```

引导模式或目标模式应用失败时立即进入同一完整恢复流程，不继续后续应用步骤。显示模式切换不使用固定延迟、同尺寸替代模式或其他刷新率 fallback。

## 2. 配置是永久合规门禁

本路线不会在游戏启动时写入目标分辨率。开启自动模式时会检查并自动修正当前检测到的国服和国际服配置，至少一个区服准备成功后才能进入待机；检测到游戏进程后，会再次检查并自动修正该进程实际区服的生效 `GameUserSettings.ini`：

```ini
bShouldLetterbox=False
bLastConfirmedShouldLetterbox=False
```

```ini
FullscreenMode=1
```

`FullscreenMode` 缺失视为不合规，修复时强制补入 `FullscreenMode=1`。检查和修复只以 `[/Script/ShooterGame.ShooterGameUserSettings]` 为目标节；注释、相似键名和其他节中的同名文本不算目标键。`[/Script/Engine.GameUserSettings]` 中即使存在相同的三个键，也不能让门禁通过。

本路线明确不检查或修改：

- `ResolutionSizeX/Y`
- `LastUserConfirmedResolutionSizeX/Y`
- `WindowPosX/Y`
- `bUseDynamicResolution`
- `LastConfirmedFullscreenMode`
- `PreferredFullscreenMode`
- Monitor 设备 ID、画质、音频、VSync、帧率和其他字段

`PreferredFullscreenMode` 不是本路线的拉伸模式字段，必须保持原值。路线 0 的 `config::apply_stretched()` 仍有自己的分辨率与窗口模式语义；Monitor 自动路线不能复用该函数。

### 2.1 生效文件定位

检查和修复使用 Monitor 自动路线专用的配置集合：

- 国服先通过 `config::find_ini_files(root, Cn)` 和 `LastKnownUser` 定位生效账户快照；只有账户快照存在时，才把同一 Config 目录下已存在的顶层 `WindowsClient\GameUserSettings.ini` 加入同步配置集合。检查与修复必须同时覆盖账户快照和顶层同步文件，避免游戏周期把顶层的宽屏状态重新传播到账户快照。
- 国际服检查顶层 `Config\WindowsClient\GameUserSettings.ini`，不扫描账户快照作为替代。

国服顶层文件不能在账户快照缺失时充当 fallback，区服路径也不互相 fallback。UI 使用与 cfg 路线一致的只读区服状态条，只展示国服和国际服安装/配置目录是否检测到；主页不重复显示两区目录，也不提供“修改配置”按钮。目录与自动修正失败详情由高级设置、日志和错误通知负责，不提供人工自动区服选择。

合规报告区分：未设置目录、未找到生效配置、读取失败、不符合要求、符合要求。修复完成后必须重新读取全部目标文件，只有新的报告为“符合要求”时才算成功。

### 2.2 永久修复与内存回滚

`config::repair_monitor_auto_config_files()` 只在 ShooterGame 目标节精确修改或补齐两个 Letterbox 字段和 `FullscreenMode=1`。为迁移曾使用错误目标节的开发版本，修复时还会删除 Engine 节中的这三个精确键；Engine 节的其他字段保持不变。它保留原文件 CRLF/LF 风格并保持幂等。

本路线的配置写入边界固定为：

- 不创建 `.valbak`。
- 不创建持久化 INI 快照。
- 不把 INI 路径或内容写入 Monitor 自动 journal。
- 游戏退出、关闭自动模式、切换路线和退出 ValStretch 时都不恢复任何旧 INI 内容。确认游戏进程已退出后，会再次永久写入并复检合规字段，防止游戏退出保存把 Letterbox 改回 `True`；关闭自动模式或进程退出状态不确定时不写 INI。
- 多文件修改前先把全部原文读入内存；任一原子写入失败时，立即回写此前已修改文件。
- 写入错误和回滚错误合并上报；进程在配置修复期间崩溃时不承诺恢复。

## 3. 稳定目标模式与引导模式

`1440x1080` 只是推荐预创建目标。用户必须从当前驱动模式目录明确选择一项，设置保存其稳定 `mode_id`：

```text
monitor_auto_target_mode_id
```

目标身份包含 GPU vendor、GDI 显示源、宽、高、色深、精确刷新率与 Windows 应用频率。同尺寸不同刷新率是不同模式。保存的 ID 缺失、重复、不再发布到 Windows 目录或无法精确应用时，目录刷新会清除失效 ID；开启自动模式会明确提示用户先创建需要的拉伸分辨率，再在可应用分辨率列表中设为目标。不得按宽高猜测或回退。

`1280x882` 是内部引导模式。用户开启自动模式的同步预检阶段，`driver_modes::ensure_monitor_auto_guide_mode()` 按当前主显示器刷新率创建或复用该模式：

- 创建前先精确解析用户目标，目标不存在时不创建引导模式。
- 创建后再次解析目标，目标身份发生变化时拒绝启动。
- 引导与目标必须属于同一个 GDI 显示源。
- 驱动自定义模式必须发布到 Windows 模式目录，并通过精确模式验证。
- 已存在的 Windows 模式通过 ValStretch registry 登记后复用。
- 引导模式与其他模式一起显示，不重复创建，也不在关闭自动模式时删除。

预检结束后直接把最终 `DriverModeCatalog` 发送给 UI。自动模式运行期间不再异步枚举目录，避免目录刷新与 Monitor 禁用或显示模式切换并发。

## 4. 设置与启动恢复

路线 1 自动模式新增设置：

```text
monitor_auto_target_mode_id  # 稳定模式 ID，默认空
monitor_auto_guide_delay_ms  # 引导模式稳定后的停留时间，默认 3000ms
```

`monitor_auto_guide_delay_ms` 允许 `100..=30000ms`，自动页使用 `100ms` 步进器调整。自动模式开启后该控件与其他模式管理操作一起锁定，避免运行中的事务时序被改变。

旧版本的 `monitor_auto_region` 字段已经从当前严格 schema 删除；包含该字段、缺少当前字段或使用旧 `schema_version` 的文件会被整体拒绝，不会被迁移、补齐或回写。用户确认重置时，原文件隔离为 `.invalid-*`，新默认设置不会根据旧 `width`、`height` 或现有 `1440x1080` 猜测目标。当前 schema 若保存路线 1 `auto_mode=true`，但缺少至少一个区服路径、自动视图或目标 ID，同样校验失败。

应用启动时若保存了自动开启状态，必须重新执行完整预检。任一条件失败时关闭并保存自动模式状态，在 UI 显示具体原因；不会保持后台等待，也不会选择替代模式。

## 5. 开启前预检

`MonitorDisableAuto::start()` 在创建监控线程前依次验证：

1. 运行配置中至少一个区服路径存在，且目标 ID、引导停留时间和轮询间隔有效。
2. 当前进程具有管理员权限。
3. 不存在未恢复的手动 Monitor journal。
4. 遗留的 Monitor 自动 journal 先在开启时就地恢复（与启动恢复共用同一恢复入口，成功即删除 journal 并继续开启）；恢复失败才拒绝开启，保留 journal 并给出处理与重试引导。
5. 不存在 `manual-display-state.json` 手动显示事务。
6. 目标 `mode_id` 唯一、已发布且可精确应用。
7. 自动修正所有已检测到的不合规配置，并要求至少一个区服准备成功。
8. `1280x882` 已创建或复用、已发布且可精确应用。
9. 引导和目标的显示源、宽高、色深和刷新率身份保持稳定。

路线 1 的全局模式快捷键必须在启动预检和线程创建前全部注销。注销失败会阻止开启；后续预检失败会恢复原快捷键集合。

若第 5 项被手动显示快照阻止，UI 只提供“恢复原始分辨率”，严格按快照恢复显示模式并在成功后清理记录。应用不提供将当前模式重设为原始模式或直接删除 `manual-display-state.json` 的入口，也禁止按分辨率大小或所谓原生模式静默猜测恢复基准。

## 6. 进程监控与失败状态

`ProcessWatcher::valorant_processes()` 返回全部候选进程并解析路径区服。监控器直接处理检测到的游戏进程，不读取保存的人工区服值。国服沿用 cfg 路线规则，使用进程路径解析出的 `live_root`；国际服使用已检测的本地配置根。未知进程布局明确失败，不默认区服，也不在国服和国际服路径之间 fallback。

检测到新 PID 后，在枚举 Monitor 或改变任何外部状态前再次检查配置、引导模式和目标模式。外部修改导致任何条件失效时，不禁用 Monitor，自动模式直接关闭。预检通过后仍必须等待该 PID 创建可见、非最小化且客户区尺寸连续稳定的顶层游戏窗口；只有窗口就绪后才能禁用 Monitor。

精确应用并回读验证 `1280x882` 后不能立即切换目标模式。状态机继续轮询该 PID 的可见游戏窗口，要求客户区连续三次精确为 `1280x882`，再通过 `DwmFlush` 等待本次桌面合成完成，并重新读取 Windows 当前模式确认设备名、宽高、色深和刷新率仍精确匹配。全部成立后进入 `WaitingForGuideDelay`，按用户设置的 `monitor_auto_guide_delay_ms` 停留，结束后才允许进入目标模式。延迟等待按短间隔检查游戏退出和自动模式停止信号，不做不可取消的固定休眠。窗口未创建、未采用引导尺寸、游戏提前退出、用户关闭自动模式或任一步超时时执行完整恢复，不调用目标模式。这里的 60 秒窗口就绪超时和 15 秒引导采用超时只是失败上限。

成功应用后用该 PID 的进程退出句柄等待，不以“是否还有同名进程”判断退出。活动周期在内存中记录从该进程解析出的配置根和区服；确认 PID 退出并完成 Monitor/桌面模式恢复后，状态机调用同一个无备份配置修正 API，只重新固化本周期实际区服配置并读取合规报告。只有复检通过才重新进入等待下一局；修正失败会关闭自动模式并报告具体错误。用户关闭自动模式、退出 ValStretch 或进程退出等待发生错误时只做设备与桌面恢复，不在仍可能运行的游戏上写 INI。

同一 PID 应用失败并完成恢复后进入 `FailedForPid`，直到该 PID 退出才重新等待，避免按轮询间隔反复禁用设备或闪屏。

运行阶段向 UI报告：

```text
等待游戏
重新检查前置条件
等待游戏窗口就绪
正在禁用 Monitor
正在切换引导分辨率
等待游戏窗口采用引导分辨率
等待引导分辨率停留时间
正在应用拉伸分辨率
拉伸中
正在恢复
当前 PID 已失败
已停止
```

## 7. Monitor 与显示事务

每个游戏周期在任何外部设备变更前读取完整 `DisplayModeSnapshot`，枚举全部 present Monitor，并验证 instance ID 唯一、全部设备均处于 started 状态且都可禁用。Monitor 自动模式负责自行禁用和恢复设备，用户不得预先在设备管理器中手动禁用 Monitor。检测到任一设备未启动时，本局在创建 journal、启动 watchdog 或改变显示状态之前失败；错误必须显示未启动及已禁用数量，并要求用户先重新启用全部 Monitor、完全退出 VALORANT 后重新启动游戏。随后创建严格 schema 的 journal：

```text
%APPDATA%\valstretch\monitor-disable-auto-transaction.json
```

journal 只包含：

```text
schema_version
transaction_id
game_pid
phase
Monitor 设备状态列表
原始 DisplayModeSnapshot
精确引导 ResolvedDriverMode
精确目标 ResolvedDriverMode
```

它绝不包含 VALORANT 配置路径、内容、备份或受管键。Monitor 自动 journal 与手动 Monitor journal、手动显示快照互斥，不能覆盖彼此的恢复现场。手动模式下，当前进程正常持有且处于 `Active` 阶段的手动 Monitor journal 可以与手动显示快照共存；应用显示模式时必须校验内存 handle 与磁盘 journal 的事务 ID 完全一致，崩溃遗留、阶段异常或 ID 错配仍必须拒绝。

持久化阶段包括：

```text
Prepared
DisablingMonitors
MonitorsDisabled
SwitchingGuideMode
GuideModeApplied
SwitchingTargetMode
Active
Restoring
```

journal 在外部状态变化前更新。独立 watchdog 通过 `--valstretch-monitor-auto-watchdog <parent_pid> <transaction_id>` 启动并确认就绪后，主进程才能禁用第一个 Monitor；复用主程序的 watchdog 冷启动就绪期限为 15 秒，超时会中止事务，不会在缺少恢复进程时继续。正常恢复删除 journal；进程崩溃后 watchdog 只恢复匹配事务 ID 的 journal。

journal 使用同目录临时文件、flush 和原子替换更新。Windows 安全软件或只读扫描句柄短暂占用目标文件时，仅对 `ACCESS_DENIED`、`SHARING_VIOLATION` 和 `LOCK_VIOLATION` 做最长 2 秒的条件重试，文件可替换后立即继续；其他错误立即失败并进入完整恢复。

## 8. 应用与恢复语义

应用阶段严格为：

```text
保存完整桌面快照
-> 持久化 journal 并启动 watchdog
-> 禁用所有目标 Monitor
-> 应用并回读验证精确 1280x882
-> 应用并回读验证精确目标模式
-> Active
```

每次显示切换都验证 GDI 设备名、宽、高、色深和刷新率。任何一步失败、游戏提前退出或用户请求停止都会进入恢复。

恢复固定为：

```text
逆序启用所有本周期被停止的 Monitor
-> 恢复完整原始桌面模式
```

恢复采用 best-effort：某个 Monitor 启用失败时继续处理其余设备，并始终尝试恢复桌面模式；桌面恢复失败也不影响所有 Monitor 启用尝试完成。最后聚合全部错误，失败时保留 journal 供下次启动或 watchdog 重试。

游戏退出、关闭自动模式、路线切换和退出 ValStretch 复用同一 `stop()`/恢复入口。切换路线前必须等待当前监控线程完成恢复。

## 9. UI 与操作锁定

路线 1 自动页提供：

- 与 cfg 路线同款的只读国服/国际服安装目录检测状态条，不重复显示目录明细。
- 重新检测安装/配置目录；开启自动拉伸时自动修正不合规配置。
- 预设与自定义模式创建。
- 已登记可用模式列表、稳定目标选择与当前目标标识。
- 明确包含 `1280x882` 的引导状态。
- 自动运行阶段和开关。

自动模式从开启到游戏周期恢复完成期间，以下操作全部锁定：创建、删除、立即应用、恢复手动原模式、目标重选、拖动排序、模式快捷键、目录修改、路线和自动/手动视图切换、手动 Monitor 操作。列表和运行状态仍实时显示。

Monitor 自动流程不调用 NVIDIA scaling API，不读写 advanced scaling `0x66`，也不读写覆盖 setting `0x67`。驱动自定义模式长期保留，只能由用户在自动模式关闭后显式删除。

## 10. 验证状态

自动化覆盖包括：

- 配置字段存在、缺失、注释、相似键、目标节、幂等和 CRLF/LF。
- 必需的 `FullscreenMode=1`、不生成 `.valbak`、多文件内存回滚及错误聚合。
- 国服账户快照与顶层同步文件、国际服顶层文件定位。
- 新设置完整严格 schema、稳定 ID 持久化、至少一个区服目录门禁，以及旧/缺失字段拒绝且不改写原文件。
- 目标稳定 ID 精确选择、同尺寸不同刷新率、Windows 模式发布与引导模式复用。
- 成功顺序、部分禁用、引导/目标失败、提前停止和 best-effort 恢复。
- journal 所有持久化阶段、严格 schema 和不包含 INI 内容。
- UI 门禁、双区服状态、修复重检、目标标识、运行期锁定和 tooltip 顶层。

提交前的 Windows 质量门禁包括 `cargo test --no-default-features --lib`、`cargo test --bin valstretch -- --test-threads=1`、`cargo clippy --all-targets -- -D warnings` 和 `cargo fmt --all -- --check`。需要真实 NVIDIA / AMD 驱动或显示设备的只读 / 创建探针保持 `#[ignore]`，不计入普通自动化通过结论。

仍需 Windows 实机验收：

1. 禁用 Monitor 后已登记的 `2560x1440`、`1440x1080`、`1280x882` 及其他模式仍可枚举。
2. 分别启动国服和国际服时均能从进程路径识别正确区服，并严格经历 `1280x882 -> 所选目标`，且实际画面无黑边。
3. 游戏退出、关闭自动模式、切换路线、退出程序和模拟崩溃后，Monitor 均重新启用并恢复完整原始桌面模式。
4. 未知安装布局不会被默认识别为任一区服，且不会禁用 Monitor 或切换显示模式。

实机验收完成前，不得把真实游戏、驱动或 Monitor 恢复结果标记为已验证。
