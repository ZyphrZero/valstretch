# Monitor 自动模式现行合同

> 状态：代码已实现，Windows 游戏与 Monitor 硬件流程待实机验收
>
> 适用范围：`resolution_route = 1`、`mode = 0`
>
> 实现模块：`src/monitor_disable_auto.rs`

本文档记录禁用 Monitor 路线自动模式的现行行为、事务边界、恢复顺序和验收标准。共享实现细节见 [`../technical.md`](../technical.md)，模块和数据导航见本目录的[模块参考](04-module-reference.md)与[数据和配置](05-data-and-configuration.md)。

## 1. 固定运行顺序

自动页不提供区服选择。自动模式按本地枚举到的 `VALORANT-Win64-Shipping.exe` PID 执行，并综合进程路径、父进程、有效 Authenticode 签名及活动 TCP 连接反向 DNS 线索识别区服。进程名本身不决定区服：

```text
选定游戏 PID，按用户设置尽力处理该区服的 cfg
-> 复核显示源，保存 Monitor 和原始桌面快照，写 journal 并启动 watchdog
-> 等待该 PID 的游戏窗口稳定
-> 禁用 Monitor 设备
-> 精确切换并验证 1280x882 引导模式
-> 等窗口采用引导尺寸，并停留用户指定的时间
-> 精确切换并验证用户选择的目标模式
-> 只读观察实际显示状态，等待该 PID 退出或用户停止
-> 逆序启用 Monitor 设备
-> 恢复原始桌面显示模式
```

引导模式或目标模式应用失败时立即进入同一完整恢复流程，不继续后续应用步骤。显示模式切换不使用固定延迟、同尺寸替代模式或其他刷新率 fallback。

## 2. 配置是尽力协作项

本路线不把目标分辨率写入 INI。开启开关只准备显示模式，不写游戏配置。发现游戏 PID 后，只有勾选「允许修改 cfg」、区服明确且找到生效配置时，才检查并按下表修正 `[/Script/ShooterGame.ShooterGameUserSettings]`。关闭该选项会跳过本局检查、修正和退出后的重写，但不会撤销过去已保存的修改。

| 用户选择 | 写入字段 | 目标值 |
|---|---|---|
| 全屏窗口（默认） / 全屏 | `FullscreenMode` | `1` / `0` |
| 填充（默认） / 不填充 | `bShouldLetterbox`、`bLastConfirmedShouldLetterbox` | `False` / `True` |

缺少目标键时按所选值补入。注释、相似键名和其他节的同名赋值都不能通过检查。目录缺失、区服证据不明确或配置写入失败只产生警告，不阻止显示事务。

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

国服账户快照缺失时，不能改用国服顶层文件或其他区服。自动页没有手选区服或“立即修复”动作；「允许修改 cfg」是运行时的写入许可，不会在勾选时写文件。可在高级设置查看目录，在日志查看该局跳过或修正失败的原因。

合规报告区分：未设置目录、未找到生效配置、读取失败、不符合要求、符合要求。修复完成后必须重新读取全部目标文件，只有新的报告为“符合要求”时才算成功。

### 2.2 永久修复与内存回滚

`config::repair_monitor_auto_config_files_with_targets()` 在 ShooterGame 节修改或补齐上述三个键，并清理 Engine 节中旧版本误写的这三个键；其他字段不变。修复保留原文件的换行风格，重复执行结果相同。

本路线的配置写入边界固定为：

- 不创建 `.valbak`。
- 不创建持久化 INI 快照。
- 不把 INI 路径或内容写入 Monitor 自动 journal。
- 不恢复旧 INI。只有确认本局 PID 已退出、显示恢复成功、没有其他游戏 PID 在运行，且本局允许写入并已定位区服目录时，才重写并复检所选目标值。主动停止、退出状态不明或仍有其他 PID 时不做这次重写。
- 多文件修改前先把全部原文读入内存；任一原子写入失败时，立即回写此前已修改文件。
- 写入错误和回滚错误合并上报；进程在配置修复期间崩溃时不承诺恢复。

## 3. 稳定目标模式与引导模式

`1440x1080` 只是推荐预创建目标。用户必须从当前驱动模式目录明确选择一项，设置保存其稳定 `mode_id`：

```text
monitor_auto_target_mode_id
```

稳定 ID 来自模式身份，不把可能重编号的 GDI 名称编码进 ID。预检还要确认模式属于当前主显示源，已发布且可精确应用。相同尺寸不代表相同模式；目标失效时须在可应用分辨率列表中重新设为目标，不得按宽高猜测。

`1280x882` 是内部引导模式。用户开启自动模式的同步预检阶段，`driver_modes::ensure_monitor_auto_guide_mode()` 按当前主显示器刷新率创建或复用该模式：

- 创建前先精确解析用户目标，目标不存在时不创建引导模式。
- 创建后再次解析目标，目标身份发生变化时拒绝启动。
- 引导与目标必须属于同一个 GDI 显示源。
- 驱动自定义模式必须发布到 Windows 模式目录，并通过精确模式验证。
- 已存在的 Windows 模式通过 ValStretch registry 登记后复用。
- 引导模式与其他模式一起显示，不重复创建，也不在关闭自动模式时删除。

预检结束后直接把最终 `DriverModeCatalog` 发送给 UI。自动模式运行期间不再异步枚举目录，避免目录刷新与 Monitor 禁用或显示模式切换并发。

## 4. 设置与启动恢复

路线 1 自动模式的相关设置：

```text
monitor_auto_target_mode_id  # 稳定模式 ID，默认空
monitor_auto_guide_delay_ms  # 引导模式稳定后的停留时间，默认 3000ms
monitor_auto_modify_cfg      # 允许修改 cfg，默认 true
monitor_auto_window_mode     # 0 全屏、1 全屏窗口，默认 1
monitor_auto_fill            # 填充画面，默认 true
monitor_auto_region          # 历史兼容字段，自动路线忽略
```

`monitor_auto_guide_delay_ms` 允许 `100..=30000ms`，自动页使用 `100ms` 步进器调整。自动模式开启后该控件与其他模式管理操作一起锁定，避免运行中的事务时序被改变。

`monitor_auto_region` 为当前严格 schema 保留的历史必填字段，只允许 `0` 或 `1`，但不会被 UI 或自动状态机读取，保存设置时重置为 `0`。旧版本缺少该字段、使用旧 `schema_version` 或包含未知字段时，文件仍会整体拒绝且不迁移、不补齐、不回写。当前 schema 若保存路线 1 `auto_mode=true`，但缺少自动视图或目标 ID 会校验失败；区服配置路径缺失、识别未知或配置修复失败只会产生警告。

应用启动时若保存了自动开启状态，必须重新执行完整预检。任一条件失败时关闭并保存自动模式状态，在 UI 显示具体原因；不会保持后台等待，也不会选择替代模式。

## 5. 开启前预检

`MonitorDisableAuto::start()` 在线程启动前完成以下检查：

1. 校验运行参数。若有上次未恢复的自动事务，必须有管理员权限，并先成功恢复该记录；失败则保留记录并停止。
2. 确认已提权，没有冲突的手动 Monitor 事务或 `manual-display-state.json`。
3. 精确解析用户目标，准备 `1280x882`，再复查目标未变，且两个模式属于同一显示源。
4. 从当前活动显示路径和 PnP 设备捕获唯一的 Monitor 接口路径及实例 ID。不能取得唯一身份就不启动。最终将模式目录交给 UI，进入等待游戏状态。

这时不检查游戏 cfg，也还没有枚举并确认本局所有 Monitor 均可禁用。发现游戏后才做单局检查；GDI 编号改变时按已保存的物理身份重新映射，不能仅按 `DISPLAYn` 判断。

路线 1 的全局模式快捷键必须在启动预检和线程创建前全部注销。注销失败会阻止开启；后续预检失败会恢复原快捷键集合。

若被手动显示快照阻止，应切到手动页点“恢复原始分辨率”；成功后再开启自动模式。不能删除快照或用猜测的原生模式代替恢复。

## 6. 进程监控与失败状态

`ProcessWatcher::valorant_processes()` 返回全部候选 PID，即使无法查询可执行文件路径。进程路径、父进程、经 `WinVerifyTrust` 验证的签名和活动连接的反向 DNS 都是区服证据；反向 DNS 不能证明原始域名。允许修改 cfg 时，自动路线对每个候选最多等待 300ms 获取补充证据。优先选择可确定的前台游戏 PID；多个 PID 且不能确定前台归属时不凭顺序选区服。证据不足或冲突便跳过 cfg，不影响显示事务。传统 cfg 路线则必须能确认区服和对应配置。

选定 PID 后，先按设置处理 cfg，再复查显示源、引导和目标。显示源或模式复查失败会停止自动监控，处理原因后须重新开启。单局开始时还要核对显示器、保存事务并启动 watchdog；只有该 PID 的可见、非最小化顶层窗口客户区稳定后，才会禁用 Monitor。

精确应用并回读验证 `1280x882` 后不能立即切换目标模式。状态机继续轮询该 PID 的可见游戏窗口，要求客户区连续三次精确为 `1280x882`，尝试通过 `DwmFlush` 等待本次桌面合成，并重新读取 Windows 当前模式确认设备名、宽高、色深和刷新率仍精确匹配。禁用 Monitor 后若 `DwmFlush` 明确返回 `DWM_E_COMPOSITIONDISABLED (0x80263001)`，视为显示拓扑重建期间的诊断警告而非失败，记录原因和重试指引后继续；其他 DWM 错误仍会完整恢复。全部硬性检查成立后进入 `WaitingForGuideDelay`，按用户设置的 `monitor_auto_guide_delay_ms` 停留，结束后才允许进入目标模式。延迟等待按短间隔检查游戏退出和自动模式停止信号，不做不可取消的固定休眠。窗口未创建、未采用引导尺寸、显示模式复检失败、游戏提前退出、用户关闭自动模式或任一步超时时执行完整恢复，不调用目标模式。这里的 60 秒窗口就绪超时和 15 秒引导采用超时只是失败上限。

成功应用后用该 PID 的退出句柄等待，同时只读观察桌面和游戏窗口。状态失配会通知 UI，并留下[诊断证据](13-diagnostics.md)，不会自动重切目标。正常退出并恢复成功后回到等待下一局；配置重写条件见第 2 节。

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
schema_version = 2
transaction_id
game_pid
phase
Monitor 设备状态列表
原始 DisplayModeSnapshot
display_source（原 Monitor 接口路径与设备实例 ID）
精确引导 ResolvedDriverMode
精确目标 ResolvedDriverMode
```

它绝不包含 VALORANT 配置路径、内容、备份或受管键。Monitor 自动 journal 与手动 Monitor journal、手动显示快照互斥，不能覆盖彼此的恢复现场。手动模式下，当前进程正常持有且处于 `Active` 阶段的手动 Monitor journal 可以与手动显示快照共存；应用显示模式时必须校验内存 handle 与磁盘 journal 的事务 ID 完全一致，崩溃遗留、阶段异常或 ID 错配仍必须拒绝。

持久化阶段包括：

```text
Prepared
WaitingForGameWindow
DisablingMonitors
MonitorsDisabled
SwitchingGuideMode
WaitingForGuideWindow
GuideModeApplied
WaitingForGuideDelay
SwitchingTargetMode
Active
Restoring
```

journal 在外部状态变化前更新。独立 watchdog 通过 `--valstretch-monitor-auto-watchdog <parent_pid> <transaction_id>` 启动并确认就绪后，主进程才能禁用第一个 Monitor；复用主程序的 watchdog 冷启动就绪期限为 15 秒，超时会中止事务，不会在缺少恢复进程时继续。正常恢复删除 journal；进程崩溃后 watchdog 只恢复匹配事务 ID 的 journal。

journal 使用同目录临时文件、flush 和原子替换更新。Windows 安全软件或只读扫描句柄短暂占用目标文件时，仅对 `ACCESS_DENIED`、`SHARING_VIOLATION` 和 `LOCK_VIOLATION` 做最长 2 秒的条件重试，文件可替换后立即继续；其他错误立即失败并进入完整恢复。

## 8. 应用与恢复语义

应用遵循第 1 节的固定顺序。窗口就绪、采用引导尺寸和引导停留不能省略。创建并开始应用事务后，硬性步骤失败、游戏提前退出或用户停止都会进入恢复，不会继续切换目标模式。

恢复固定为：

```text
逆序启用所有本周期被停止的 Monitor
-> 恢复完整原始桌面模式
```

恢复采用 best-effort：某个 Monitor 启用失败时继续处理其余设备，并始终尝试恢复桌面模式；桌面恢复失败也不影响所有 Monitor 启用尝试完成。最后聚合全部错误，失败时保留 journal 供下次启动或 watchdog 重试。

桌面恢复按 **journal 自身的 `display_source`** 匹配当前活动显示路径：接口路径和实例 ID 必须同时匹配且结果唯一，再用当前 GDI 名恢复原桌面快照。恢复不读取 `custom-mode-registry.json`，也不靠引导/目标模式的登记推断原显示器。找不到原设备时确认原显示器连接并启用；若身份已变或匹配不唯一，保留记录和诊断报告，不要改写 ID 或删除文件。

**从旧版升级：** schema 1 不含完整恢复身份；`0.5.7` 不迁移也不删除。先用生成记录的版本正常完成恢复，再升级。旧版也无法恢复时保留原记录并导出诊断报告，由开发者结合实机核对；重复启动新版或重建模式登记表不能补全旧记录。

游戏退出、关闭自动模式、路线切换和退出 ValStretch 复用同一 `stop()`/恢复入口。切换路线前必须等待当前监控线程完成恢复。

## 9. UI 与操作锁定

路线 1 自动页提供：

- 不显示自动区服选择；国服/国际服目录状态仅在高级设置中查看。
- 重新检测安装/配置目录；通过「允许修改 cfg」及窗口模式、填充选项配置本局写入目标。
- 预设与自定义模式创建。
- 已登记可用模式列表、稳定目标选择与当前目标标识。
- 明确包含 `1280x882` 的引导状态。
- 自动运行阶段和开关。

自动开关打开期间不允许创建、删除、立即应用、恢复手动原模式、重选目标、排序、编辑模式快捷键、修改目录或切换路线/视图；一局结束回到等待状态并不解锁。例外是逐设备 Monitor 面板：事务处于 `Active`（包括 UI 提示显示状态变化）时可临时切换快照内的设备。该操作不改原始快照，退出仍按事务开始时的状态恢复。

Monitor 自动流程不调用 NVIDIA scaling API，不读写 advanced scaling `0x66`，也不读写覆盖 setting `0x67`。驱动自定义模式长期保留，只能由用户在自动模式关闭后显式删除。

## 10. 验证状态

自动化覆盖包括：

- 配置字段存在、缺失、注释、相似键、目标节、幂等和 CRLF/LF；配置不可用时警告不阻断自动事务。
- 禁止修改 cfg 时跳过检查；允许时按窗口模式和填充目标写入，不生成 `.valbak`，覆盖多文件内存回滚及错误聚合。
- 国服账户快照与顶层同步文件、国际服顶层文件定位。
- 多源区服证据权重、冲突保持未知、区服不明跳过 cfg 协作但继续显示事务；历史 `monitor_auto_region` 字段忽略。
- 目标稳定 ID 精确选择、同尺寸不同刷新率、Windows 模式发布与引导模式复用。
- 成功顺序、部分禁用、引导/目标失败、提前停止和 best-effort 恢复。
- 恢复不依赖模式登记表；覆盖 GDI 重编号、同一编号被其他显示器复用、设备实例改变、复制显示歧义，以及遗留的不完整 journal 保留与升级引导。
- journal 所有持久化阶段、严格 schema 和不包含 INI 内容。
- UI 门禁、移除自动区服选择、修复重检、目标标识、运行期锁定和 tooltip 顶层。

提交前的 Windows 质量门禁包括 `cargo test --no-default-features --lib`、`cargo test --bin valstretch -- --test-threads=1`、`cargo clippy --all-targets -- -D warnings` 和 `cargo fmt --all -- --check`。需要真实 NVIDIA / AMD 驱动或显示设备的只读 / 创建探针保持 `#[ignore]`，不计入普通自动化通过结论。

仍需 Windows 实机验收：

1. 禁用 Monitor 后已登记的 `2560x1440`、`1440x1080`、`1280x882` 及其他模式仍可枚举。
2. 使用国服和国际服受支持布局启动游戏时，自动证据能选中对应配置协作目标并严格经历 `1280x882 -> 所选目标`；路径不可查询时父进程、签名或反向 DNS 证据可参与识别，无法确认时显示事务仍继续且不修改错误区服配置。
3. 游戏退出、关闭自动模式、切换路线、退出程序和模拟崩溃后，Monitor 均重新启用并恢复完整原始桌面模式。
   同一进程连续完成至少两局，再关闭自动模式并确认手动模式仍可应用与恢复。另验收复用已有引导模式的场景；对旧版遗留记录，验收标准是新版拒绝并保留记录，而不是自动迁移。
4. 区服目录缺失、配置只读、区服证据冲突或路径不可查询时只产生可操作警告，不会阻止 Monitor 或切换显示模式；旧 cfg 路线的未知安装布局仍不会被默认识别。

实机验收完成前，不得把真实游戏、驱动或 Monitor 恢复结果标记为已验证。
