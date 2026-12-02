# 数据与配置

## 1. 用户数据根目录

所有生产代码经 `app_paths.rs` 解析唯一根目录：

```text
%APPDATA%\valstretch
```

项目的应用状态集中在该目录。不要把 `%LOCALAPPDATA%\VALORANT` 与 `%APPDATA%\valstretch` 混淆：前者是国际服游戏配置根，后者是 ValStretch 自己的状态目录。

## 2. 持久化文件总表

| 文件 | Schema | 写入者 | 生命周期 | 删除条件 |
|---|---:|---|---|---|
| `settings.json` | `1`，缺失字段取默认值，未知字段忽略 | `settings.rs` / `main.rs` | 长期 | 损坏或值不合法时，用户确认后隔离为 `.invalid-*` |
| `custom-mode-registry.json` | `1` | `driver_modes/store.rs` | 长期 | 删除或注销模式时更新条目，不要求删除空文件 |
| `driver-mode-order.json` | `1` | `driver_modes/store.rs` | 长期 | 无自动恢复语义 |
| `driver-mode-hotkeys.json` | `2` | `driver_mode_hotkeys.rs` | 长期 | 用户确认后隔离无效文件 |
| `manual-display-state.json` | `1` | `manual_display_state.rs` | 跨重启 | 用户显式恢复成功，或切换失败后成功回滚到原模式 |
| `legacy-route-transaction.json` | `1` | `legacy_route_recovery.rs` | 单局旧 cfg/ini 自动事务 | 已尝试 INI 和桌面恢复步骤均未报错；缺备份的边界见第 11 节 |
| `monitor-disable-transaction.json` | `3` | `monitor_disable_route.rs` | 手动 Monitor 事务 | Monitor 全部恢复成功 |
| `monitor-disable-auto-transaction.json` | `2` | `monitor_disable_auto.rs` | 单局自动事务 | 已改变外部状态后，须完成 Monitor 和桌面恢复才能清理 |

这些文件有不同所有者，不能合并成一个“状态文件”并在退出时统一删除。Journal 尤其是崩溃恢复证据，恢复不完整时必须保留。

## 3. `settings.json` 语义

### 加载规则

`Settings::load()`：

1. 文件不存在时返回内置默认值，不强制立即创建文件。
2. 先解析为 JSON，由 `check_schema_version()` 检查整数 `schema_version`：缺少版本号（0.5 之前的文件）或比当前版本（`1`）更新时拒绝，后者提示升级 ValStretch；原文件不变。
3. 再反序列化为 `Settings`。结构体带 `#[serde(default)]`：**缺失字段取 `Default` 中的值，未知字段忽略**，因此新增或删除字段都不需要迁移，也不改版本号。字段类型错误或 `null` 仍然拒绝。
4. 最后执行 `validate()`。非法值和交叉约束失败时拒绝，且不改写原文件。
5. 加载本身从不写文件；下次保存设置时才写出完整的当前字段，已删除的旧字段随之消失。
6. 加载失败时，常规 Windows 启动会显示原生确认框；只有用户选择“是”后才把原文件隔离为同目录的 `.invalid-*` 诊断副本，并创建全新默认文件。

以下五组表列出 [`Settings` 和 `Default`](../../src/settings.rs) 的全部字段及默认值。文件里缺少的字段按此表取默认值；`borderless_window`、`monitor_auto_region` 等已移除的字段会被忽略。

只有不兼容的变化（字段改名、改类型或改含义）才递增 `SETTINGS_SCHEMA_VERSION`，并在 `check_schema_version()` 中加入从旧版本转换的步骤和测试。

### 路径与区域字段

| 字段 | 默认 | 允许值/含义 |
|---|---|---|
| `schema_version` | `1` | 必须存在；比当前版本更新时拒绝。新增字段不改此值 |
| `config_root` | `""` | 当前选中的路径槽；空或绝对路径 |
| `config_root_cn` | `""` | 国服 `live` 根；空或绝对路径 |
| `config_root_intl` | `""` | 国际服 `%LOCALAPPDATA%\VALORANT` 根；空或绝对路径 |
| `config_region` | `0` | 高级设置路径槽：`0` 国服，`1` 国际服 |
| `manual_config_region` | `0` | 传统手动操作区服：`0` 国服，`1` 国际服 |

### 分辨率和路线字段

| 字段 | 默认 | 允许值/含义 |
|---|---|---|
| `width` | `1440` | 传统路线宽，`1..=16000` |
| `height` | `1080` | 传统路线高，`1..=16000` |
| `resolution_route` | `1` | `0` 传统 cfg，`1` 禁用 Monitor |
| `mode` | `0` | `0` 自动视图，`1` 手动视图 |
| `auto_mode` | `false` | 是否在启动时恢复自动监控 |
| `monitor_auto_target_mode_id` | `""` | 路线 1 自动目标稳定 ID，最多 128 个 UTF-8 字节，无控制字符 |
| `monitor_auto_guide_delay_ms` | `3000` | 引导稳定后的停留，`100..=30000` |
| `monitor_auto_modify_cfg` | `true` | 允许 Monitor 自动路线在本局检查和修正 INI；关闭后连退出重写也跳过 |
| `monitor_auto_window_mode` | `1` | 允许修正时写入的 `FullscreenMode`：`0` 全屏，`1` 全屏窗口（无边框） |
| `monitor_auto_fill` | `true` | 允许修正时，填充写两个 letterbox 字段为 `False`，不填充写 `True` |
| `poll_interval_ms` | `250` | 进程轮询间隔，`50..=10000` |

交叉约束：

- 路线 0 开启自动模式时，至少一个配置路径不能为空。
- 路线 1 开启自动模式时，必须处于自动视图并有目标稳定 ID；区服由运行进程证据判定，区服目录可以为空。
- 路线 1 不使用 `width/height` 代替目标稳定 ID。

### UI、通知和启动字段

| 字段 | 默认 | 允许值/含义 |
|---|---|---|
| `show_log` | `false` | 是否展开运行日志 |
| `dark_mode` | `true` | 暗色主题 |
| `ui_animations` | `true` | 界面过渡动画；开启时忽略 Windows「动画效果」系统设置，关闭时过渡立即完成。旧文件没有该字段时取默认值 |
| `language` | 按系统界面语言 | `0..=6`，未匹配时为 `1`（英文） |
| `launch_at_startup` | `false` | 是否创建当前用户登录计划任务；启动时清理旧版 HKCU Run 项 |
| `startup_minimized_to_tray` | `false` | 自启动命令是否附加 `/silent`；要求 `launch_at_startup=true` |
| `close_to_tray` | `false` | 主窗口关闭按钮改为隐藏到托盘 |
| `notify_enabled` | `true` | 是否显示屏幕 Toast |
| `notify_position` | `4` | `0` 右下、`1` 右上、`2` 左下、`3` 左上、`4` 顶中、`5` 底中 |
| `notify_duration_secs` | `3` | `1..=20` 秒 |
| `disclaimer_seen` | `false` | 是否完成首次使用须知确认 |
| `window_width` | `400` | 主窗口逻辑宽度，`400..=3840`，不是桌面分辨率 |
| `window_height` | `392` | 主窗口逻辑高度，`392..=2160`；实际显示还受当前页面所需高度约束 |

### NVIDIA 缩放字段

| 字段 | 默认 | 允许值/含义 |
|---|---|---|
| `scaling_method` | `2` | `0` 纵横比、`1` 无缩放、`2` 全屏幕、`3` 整数缩放 |
| `scaling_device` | `0` | `0` GPU、`1` 屏幕 |
| `scaling_override` | `false` | NVIDIA 驱动独立 override（setting `0x67`）的最后已知值 |

启动和进入高级设置时分别读取 `0x66`（模式/设备）和 `0x67`（override），**两次都成功**才同步这组三个值；启动时与保存值不同才回写。任一读取失败，整组标为不可用，不采用另一项的部分结果。此时界面保留的是上次已知值，不能证明驱动当前状态。

### AMD 缩放字段

| 字段 | 默认 | 允许值/含义 |
|---|---|---|
| `amd_scaling_method` | `0` | `0` 保持纵横比、`1` 整个面板、`2` 居中 |
| `amd_gpu_scaling` | `true` | GPU scaling |
| `amd_integer_scaling` | `false` | integer scaling |
| `amd_hdcp` | `true` | HDCP 支持；修改后可能需重启 Windows |

### 保存规则

保存前调用 `Settings::validate()`。验证失败时不写文件。`settings.json`、快捷键、模式 registry、模式顺序和手动显示状态使用 `atomic_file`：在目标同目录创建唯一临时文件，完整写入并 `sync_all` 后，通过 `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)` 原子替换。正式文件不会先被截断。性能优化不保存文件，而是即时写入 Windows 设置并回读验证。

性能优化不属于 `settings.json`，也没有独立快照 schema、生命周期或恢复责任；它只在用户拨动开关后即时写入对应目标值，详见 [Windows 性能优化子系统](12-performance-optimization.md)。

## 4. 新增设置字段的完整清单

新增字段时必须同步：

1. `Settings` struct。
2. `Default`。
3. `validate()` 和必要的 `SettingsValidationError`。
4. `SettingsValidationError::i18n_key()` / `i18n_args()`。
5. `ui/app-window.slint` 对应属性。
6. `main.rs` 的设置到 UI 初始化。
7. `main.rs::current_settings()` 的 UI 到设置回收。
8. 保存触发点和外部系统同步。
9. 不需要递增 `SETTINGS_SCHEMA_VERSION`：旧文件缺失新字段时自动取 `Default`。只有改名、改类型或改含义时才升版本并写转换步骤。
10. `settings.rs` 中与新字段相关的默认值和非法值测试；默认值对老用户有特别含义时，补一个旧文件缺失该字段的加载测试。
11. 若新增错误 key 或界面文案，同步七个 i18n 文件。

漏掉任何一项都可能导致设置无法持久化、启动 panic 或 UI 看似成功但重启丢失。

## 5. VALORANT 配置根

### 用户可选择的国服根

典型值：

```text
F:\Tencent Games\VALORANT\live
F:\WeGameApps\rail_apps\无畏契约(2001715)\live
F:\WeGameApps\rail_apps\VALORANT(2001715)\live
```

从 `live` 根继续拼接：

```text
ShooterGame\Saved\Config
```

### 用户可选择的国际服根

典型值：

```text
C:\Users\<user>\AppData\Local\VALORANT
```

从该根继续拼接：

```text
Saved\Config
```

`config::config_dirs()` 负责兼容用户可能选择的合法根层级。调用方应传明确的区服，不要自行字符串拼接并全目录搜索。

## 6. 生效 `GameUserSettings.ini` 定位

### 国服

国服实际加载账户快照：

```text
<Config>\<AccountDirectory>\WindowsClient\GameUserSettings.ini
```

账户身份来自：

```text
<Config>\WindowsClient\RiotLocalMachine.ini

[UserInfo]
LastKnownUser=<UUID>
```

`<AccountDirectory>` 必须以 `LastKnownUser` UUID 开头，以覆盖纯 UUID、`-ap`、`-alpha1` 等后缀。读不到 `LastKnownUser`、找不到匹配目录或目标文件不存在时明确失败。

传统 `find_ini_files(root, Cn)` 不把顶层同步文件当作生效文件。Monitor 自动专用集合只有在账户快照存在时，才额外包含已存在的：

```text
<Config>\WindowsClient\GameUserSettings.ini
```

这样可防止顶层同步文件在下一局把宽屏 letterbox 状态重新传播到账户快照，但它绝不能在账户快照缺失时作为 fallback。

### 国际服

国际服使用 UE 标准顶层位置：

```text
<Config>\WindowsClient\GameUserSettings.ini
```

不扫描账户目录中的同名文件作为替代。

## 7. `.valbak` 备份

传统路线的备份路径：

```text
GameUserSettings.ini
GameUserSettings.ini.valbak
```

语义：

- 首次应用创建备份。
- 已有备份不覆盖，保留最早原文。
- 恢复从备份写回正式 INI。
- 没有备份是“没有可恢复状态”，不是创建空文件或猜测默认值。
- Monitor 自动路线完全不使用 `.valbak`。

## 8. 两套 INI 写入合同

### 传统路线

目标函数：`apply_stretched()`。

| 范围 | 行为 |
|---|---|
| 分辨率 | 写目标宽高和 last confirmed 宽高 |
| 窗口位置 | 写 `0,0` |
| letterbox | 两个字段写 `False` |
| 动态分辨率 | 写 `False` |
| 窗口模式 | current/confirmed/preferred 全部写 `2` |
| 备份 | 首次写入前创建 `.valbak` |
| 恢复 | 自动：退出游戏或停止监控时从 `.valbak` 尽力恢复并尝试恢复桌面宽高；手动：用户对所选区服执行恢复，桌面原宽高只保存在本次进程内 |

**实现与约束的差距：** `apply_stretched()` 的键名匹配精确，但不限定节：已有键改全文件第一处赋值；普通缺失键插到 `[/Script/Engine.GameUserSettings]` 节头后，没有该节则追加到文件末尾；缺失的 `FullscreenMode` 优先插在全文件首个 `HDRDisplayOutputNits` 后。跨节同名键可能改错。不能把“只改目标节”当成已有保证；改进要求见[开发指南](10-development-guide.md)。

### Monitor 自动路线

`monitor_auto_modify_cfg=false` 时，自动状态机不检查、不修改本局 INI，也不在退出时重写；Monitor 手动路线始终不改 INI。允许修改时，默认组合走 `repair_monitor_auto_config_files()`，其他组合走 `repair_monitor_auto_config_files_with_targets()`，修复范围如下：

| 范围 | 行为 |
|---|---|
| letterbox | ShooterGame 节的 `bShouldLetterbox`、`bLastConfirmedShouldLetterbox` 均按 `monitor_auto_fill` 写入 |
| 当前窗口模式 | ShooterGame 节 `FullscreenMode` 按 `monitor_auto_window_mode` 写 `0` 或 `1` |
| confirmed/preferred | 不检查、不修改 |
| 分辨率/窗口位置 | 不检查、不修改 |
| Engine 节遗留错误键 | 删除三个精确门禁键，保留其他字段 |
| 备份 | 不创建 `.valbak` |
| 退出后 | 不恢复旧 INI。确认本局 PID 退出、显示事务恢复成功、本局有明确区服和目录且没有其他游戏 PID 时，才按同一目标再次修正；失败只告警 |

两者都保留原换行风格并要求幂等，但业务边界完全不同。

## 9. Monitor 自动配置报告

`MonitorAutoConfigStatus` 区分：

- `RootNotConfigured`
- `EffectiveConfigNotFound`
- `ReadFailed`
- `NonCompliant`
- `Compliant`

内容检查区分目标节缺失、目标节内缺键和值不符。仅有 Engine 节遗留键不单独算违规；实际执行修复时才顺手删除那三个精确键。

目标 ShooterGame 节整体缺失时，修复函数不会创建一个看似完整的新节；这只会产生非阻断警告。用户需要配置生效时，正确引导是：

1. 退出 VALORANT 和 Riot Client。
2. 将异常配置文件改名备份。
3. 启动对应区服并保存一次游戏设置。
4. 正常退出游戏，让客户端生成完整配置。
5. 回到 ValStretch 重新检测/开启。

## 10. 多文件配置修复事务

国服 Monitor 自动可能同时修复账户快照和顶层同步文件。流程：

1. 定位完整目标集合。
2. 逐文件读取原文到内存并计算新内容。
3. 对内容有变化的文件预检文件和父目录的可写性。
4. 跳过内容未变的文件。
5. 对有变化的文件逐个原子替换。
6. 任一写入失败时，按逆序写回此前已经修改的文件。
7. 聚合原始写入错误与所有回滚错误。
8. 重新读取全部文件并确认 `Compliant`。

此处的内存回滚只覆盖函数存活期间的写入失败。进程在修复中崩溃不承诺恢复，因此不能把它描述成持久事务。

## 11. Journal 数据

### 旧 cfg/ini 自动 journal

概念字段：

- `schema_version`
- `transaction_id`
- `phase`
- 稳定排序后的目标 `GameUserSettings.ini` 绝对路径列表
- 改写前已经持久化登记的“已尝试”路径列表
- 原始桌面宽高

它不复制 INI 内容；文件恢复仍使用相邻 `.valbak`，并保留最早原文不覆盖。恢复只处理“已尝试”列表，不重新扫描配置根，也不恢复尚未开始写入的目标文件；处理完所有文件后始终尝试恢复原桌面宽高。

**恢复证据的限制：** 路径在尝试备份/写入前登记，登记不证明备份已生成。`restore_backup()` 在没有 `.valbak` 时返回 `Ok(false)`；传统自动的正常恢复和启动恢复均不将它计为错误。若备份在成功改写后被移走，journal 仍可能被清理，不能据此宣称原文已还原。

### 手动 Monitor journal

概念字段：

- `schema_version`
- `transaction_id`
- `phase`
- 操作前全部 present Monitor 的 `MonitorDeviceState` 列表；手动单台开关会把对应项更新为用户选定的恢复目标

它不含桌面模式。批量禁用只作用于原先 started 的设备；恢复按记录逆序对照当前 present 列表，仅启用目标为 started 而当前未启动的设备，不通过禁用设备来强行对齐状态。

### Monitor 自动 journal

概念字段：

- `schema_version = 2`、`transaction_id`、`phase`、`game_pid`
- `monitors`：本局开始时所有 present Monitor 的原始状态，必须全部 started
- `original_display_mode`：原桌面完整快照；`guide_mode`、`target_mode`：已解析的引导与目标模式
- `display_source`：非空的 `monitor_device_path` **和** `monitor_instance_id`，该实例必须在 `monitors` 内

它不含 INI 内容。`Active` 阶段对事务内设备做的临时切换不改原始快照。恢复桌面时，在活动显示路径中用保存的接口路径和实例 ID 唯一匹配当前 GDI 名，再用该名恢复快照；不读模式 registry，不按旧 `DISPLAYn`、型号或尺寸猜测。找不到或不唯一就保留记录并报告。旧 schema 缺少恢复证据：**不要删除、改版本号或补字段**，保留文件和诊断报告，用生成记录的版本正常恢复后再升级；旧版也无法恢复时联系开发者核对原显示器和桌面模式。

### 原子替换

三种事务 journal 都通过 `recovery.rs` 在同目录写临时文件、flush，并使用 `MoveFileExW` write-through 原子替换。临时文件必须位于同一目录，以避免跨卷替换失去原子性；Windows 短暂文件锁只对已确认的共享/锁定错误做有界条件重试。

## 12. 驱动模式 registry 与排序

### `custom-mode-registry.json`

记录 ValStretch 创建或显式登记的模式身份。归属匹配键（`driver_modes::RegistryTarget::same_display_source`）：

- 双方 `monitor_device_path` 均非空时，按 `GPU vendor + Monitor 设备接口路径` 忽略大小写精确匹配。
- 任一方为空时回退 `GPU vendor + GDI display source name`。

原因：GDI 显示编号（`\\.\DISPLAYn`）在显示器被禁用再启用后会重新分配——Monitor 自动路线每局游戏都会触发该循环，只按 GDI 名匹配会让已登记模式在下一次启动后从列表中消失、自动目标被清空。Monitor 设备接口路径（`\\?\DISPLAY#<EDID 哈希>#<父设备&实例>#...`）在同一台显示器接同一端口时跨禁用/启用循环稳定，是正确的物理归属键；但禁用期间 Windows 会把它清空，因此必须保留 GDI 回退而不是删除它。

Registry 区分：

- ValStretch 真正创建的驱动自定义模式，可由用户显式删除。
- 用户选择时复用并登记的 Windows/驱动既有模式，从列表移除只注销 registry，不删除实际驱动模式。

`stable_mode_id()` 则只对 `ModeIdentity` 的序列化内容计算哈希，前缀为 `nvidia-`、`amd-` 或 `existing-`。它标识**模式**，不含 GDI 名或物理显示器路径；用在当前显示源的目录内，不能替代 registry 归属或自动恢复身份。新建或登记前必须取得物理路径，因此应先在 Monitor 启用时准备模式，再禁用并应用已有模式。

### `driver-mode-order.json`

保存稳定模式 ID 的顺序。刷新目录时只对仍存在的 ID 应用顺序；新增模式插到顶部。排序文件不能创造不存在的模式，也不能让失效目标自动映射到同尺寸模式。

### `driver-mode-hotkeys.json`

保存 `mode_id -> normalized hotkey`。持久化绑定和运行时 `RegisterHotKey` 集合分开：暂时不可见的模式保留磁盘绑定，但不进行系统注册。

## 13. Windows 启动状态

本节记录登录计划任务和迁移时清理的旧注册表状态。性能优化涉及的注册表路径、目标值和即时写入顺序见 [Windows 性能优化子系统](12-performance-optimization.md)。

开机启动由 Windows 任务计划程序管理，任务名称是：

```text
ValStretch
ValStretch (Admin)
```

两者按当前进程权限择一创建，触发器为当前用户登录，主体使用 `InteractiveToken`；管理员进程创建 `HighestAvailable` 运行级别，普通进程创建 `LeastPrivilege`。任务动作指向当前 exe，启用“自启动后最小化到托盘”时传入 `/silent`。任务定义以 UTF-16 XML 暂存于 `%APPDATA%\valstretch\tasks`，创建后通过 `schtasks /Query` 确认。启动文件夹快捷方式不是受支持的启动来源。

旧版安装可能留有以下 Run 项和任务管理器禁用标记：

```text
HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ValStretch
HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run\ValStretch
```

`autostart::synchronize()` 会删除旧 Run 值及对应禁用标记；键或值不存在视为无需处理，注册表删除失败会保留为明确错误。启动时也会同步一次，因而可清理旧项。任务创建成功会查询确认；关闭开关时删除用户任务并验证不存在。非提升进程不能删除管理员级任务，会要求以管理员身份运行后重试。

`persist_settings()` 先同步计划任务，成功后才原子保存 `settings.json`。同步失败时 UI 恢复此前两个自启开关，不保存新状态；若设置文件保存失败，则尝试恢复此前的 Windows 登录任务，并在错误中合并报告恢复失败。应用启动时同步失败只影响下次登录，不终止当前会话。临时目录中的 exe 会在创建任务前被拒绝。

## 14. 数据恢复原则

- 不要手工删除未恢复 journal 来“解除阻塞”；这会丢失恢复依据。
- 不要编辑稳定模式 ID 来指向看似同尺寸的模式；应在 UI 重新选择目标。
- 不要用顶层国服 INI 替代账户快照。
- 不要把 `settings.json` 中的缩放值视为驱动真相。
- 不要覆盖 `.valbak`，除非用户明确决定放弃最早原始配置。
- 性能优化写入失败后不要假设系统已回到原状态；刷新确认实际状态，处理错误点名的根因后再次拨动未生效项目。
- 处理 `settings.json` 或 `driver-mode-hotkeys.json` 的旧 schema/损坏 JSON 时，使用启动确认框隔离错误点名的单个文件；应用会保留 `.invalid-*` 诊断副本并创建全新默认文件。不要手动删除整个数据目录，也不要把 journal 当普通配置隔离。
