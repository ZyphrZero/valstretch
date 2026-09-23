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
| `settings.json` | `1`，完整严格字段集合 | `settings.rs` / `main.rs` | 长期 | 用户确认后隔离为 `.invalid-*` |
| `custom-mode-registry.json` | `1` | `driver_modes/store.rs` | 长期 | registry 为空时可清理 |
| `driver-mode-order.json` | `1` | `driver_modes/store.rs` | 长期 | 无自动恢复语义 |
| `driver-mode-hotkeys.json` | `2` | `driver_mode_hotkeys.rs` | 长期 | 用户确认后隔离无效文件 |
| `manual-display-state.json` | `1` | `manual_display_state.rs` | 跨重启 | 用户显式恢复原模式成功 |
| `legacy-route-transaction.json` | `1` | `legacy_route_recovery.rs` | 单局旧 cfg/ini 自动事务 | 已尝试 INI 和桌面全部恢复成功 |
| `monitor-disable-transaction.json` | `3` | `monitor_disable_route.rs` | 手动 Monitor 事务 | Monitor 全部恢复成功 |
| `monitor-disable-auto-transaction.json` | `1` | `monitor_disable_auto.rs` | 单局自动事务 | Monitor 和桌面全部恢复成功 |

这些文件有不同所有者，不能合并成一个“状态文件”并在退出时统一删除。Journal 尤其是崩溃恢复证据，恢复不完整时必须保留。

## 3. `settings.json` 语义

### 加载规则

`Settings::load()`：

1. 文件不存在时返回内置默认值，不强制立即创建文件。
2. 文件存在时一次性反序列化完整 `Settings`，根值必须是 JSON object。
3. `schema_version` 必须精确等于 `1`。
4. 缺失字段、未知字段、旧字段、`null`、非法值和交叉约束失败全部拒绝。
5. 加载失败时不修改原文件，也不静默关闭功能或填充默认值。
6. 常规 Windows 启动会显示原生确认框；只有用户选择“是”后才把原文件隔离为同目录的 `.invalid-*` 诊断副本，并创建全新默认文件。

这是新版本的严格边界，不提供旧 schema 迁移或兼容解析。`borderless_window` 等旧字段与任何未知字段一样直接导致拒绝；`monitor_auto_region` 为保留的历史 schema 字段，运行逻辑忽略它。

### 路径与区域字段

| 字段 | 默认 | 允许值/含义 |
|---|---|---|
| `schema_version` | `1` | 必须精确等于当前 schema |
| `config_root` | `""` | 当前选中的兼容路径槽；空或绝对路径 |
| `config_root_cn` | `""` | 国服 `live` 根；空或绝对路径 |
| `config_root_intl` | `""` | 国际服 `%LOCALAPPDATA%\VALORANT` 根；空或绝对路径 |
| `config_region` | `0` | 高级设置路径槽：`0` 国服，`1` 国际服 |
| `manual_config_region` | `0` | 传统手动操作区服：`0` 国服，`1` 国际服 |
| `monitor_auto_region` | `0` | 历史兼容字段：只允许 `0`/`1`；自动路线不读取，保存时写为 `0` |

### 分辨率和路线字段

| 字段 | 默认 | 允许值/含义 |
|---|---|---|
| `width` | `1440` | 传统路线宽，`1..=16000` |
| `height` | `1080` | 传统路线高，`1..=16000` |
| `resolution_route` | `1` | `0` 传统 cfg，`1` 禁用 Monitor |
| `mode` | `0` | `0` 自动视图，`1` 手动视图 |
| `auto_mode` | `false` | 是否在启动时恢复自动监控 |
| `monitor_auto_target_mode_id` | `""` | 路线 1 自动目标稳定 ID，最长 128，无控制字符 |
| `monitor_auto_guide_delay_ms` | `3000` | 引导稳定后的停留，`100..=30000` |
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
| `language` | 按系统语言 | `0..=6`，映射见 i18n 章节 |
| `launch_at_startup` | `false` | 是否写入 HKCU Run；启用时同时清除 ValStretch 的 StartupApproved 禁用标记 |
| `startup_minimized_to_tray` | `false` | 自启动命令是否附加 `/silent`；要求 `launch_at_startup=true` |
| `close_to_tray` | `false` | 主窗口关闭按钮改为隐藏到托盘 |
| `notify_enabled` | `true` | 是否显示屏幕 Toast |
| `notify_position` | `4` | `0` 右下、`1` 右上、`2` 左下、`3` 左上、`4` 顶中、`5` 底中 |
| `notify_duration_secs` | `3` | `1..=20` 秒 |
| `disclaimer_seen` | `false` | 是否完成首次使用须知确认 |

### NVIDIA 缩放字段

| 字段 | 默认 | 允许值/含义 |
|---|---|---|
| `scaling_method` | `2` | `0` 纵横比、`1` 无缩放、`2` 全屏幕、`3` 整数缩放 |
| `scaling_device` | `0` | `0` GPU、`1` 屏幕 |
| `scaling_override` | `false` | NVIDIA 驱动独立 override（setting `0x67`）的最后已知值 |

启动和进入高级设置时优先读取驱动。读取成功时，驱动值覆盖 UI 并回写设置；读取失败时才展示保存值。`scaling_override` 不是驱动真相的替代品，而是读取失败时的最后已知状态。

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
9. `settings.rs` 的完整 round-trip、缺字段、未知字段、旧 schema、默认值和非法值测试。
10. 若新增错误 key，同步七个 i18n 文件。

漏掉任何一项都可能导致设置无法持久化、启动 panic、未知字段拒绝或 UI 看似成功但重启丢失。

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
| 退出恢复 | 是 |

### Monitor 自动路线

目标函数：`repair_monitor_auto_content()` / `repair_monitor_auto_config_files()`。

| 范围 | 行为 |
|---|---|
| letterbox | ShooterGame 节两个字段写 `False` |
| 当前窗口模式 | ShooterGame 节 `FullscreenMode=1` |
| confirmed/preferred | 不检查、不修改 |
| 分辨率/窗口位置 | 不检查、不修改 |
| Engine 节遗留错误键 | 删除三个精确门禁键，保留其他字段 |
| 备份 | 不创建 `.valbak` |
| 退出恢复 | 不恢复；确认游戏退出后对可用配置再次尽力固化，失败只告警 |

两者都保留原换行风格并要求幂等，但业务边界完全不同。

## 9. Monitor 自动配置报告

`MonitorAutoConfigStatus` 区分：

- `RootNotConfigured`
- `EffectiveConfigNotFound`
- `ReadFailed`
- `NonCompliant`
- `Compliant`

内容级 issue 区分缺失、错误值、错误节等具体原因。UI 可以简化为状态条，但日志和错误必须保留精确文件与原因。

目标 ShooterGame 节整体缺失时，修复函数不会创建一个看似完整的新节；这只会产生非阻断警告。用户需要配置生效时，正确引导是：

1. 退出 VALORANT 和 Riot Client。
2. 将异常配置文件改名备份。
3. 启动对应区服并保存一次游戏设置。
4. 正常退出游戏，让客户端生成完整配置。
5. 回到 ValStretch 重新检测/开启。

## 10. 多文件配置修复事务

国服 Monitor 自动可能同时修复账户快照和顶层同步文件。流程：

1. 定位完整目标集合。
2. 读取所有原文到内存。
3. 检查每个文件及其父目录的只读状态。
4. 计算全部新内容。
5. 逐个原子写入。
6. 任一写入失败时，回写此前已经修改的文件。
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

它不复制 INI 内容；文件恢复仍使用相邻 `.valbak`，并保留最早原文不覆盖。恢复只处理“已尝试”列表，不重新扫描配置根，也不恢复尚未开始写入的目标文件；处理完所有文件后始终尝试恢复原桌面分辨率。

### 手动 Monitor journal

概念字段：

- `schema_version`
- `transaction_id`
- `phase`
- 本次操作前的 `MonitorDeviceState` 列表

它不含桌面模式。恢复时只启用本事务记录的设备。

### Monitor 自动 journal

概念字段：

- `schema_version`
- `transaction_id`
- `phase`
- `game_pid`
- Monitor 原始状态列表
- `original_display_mode`
- `guide_mode`
- `target_mode`

它不含 INI 内容，因为配置协作是永久状态，不参与外部显示事务恢复；配置协作失败也不改变 journal 的显示恢复责任。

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

### `driver-mode-order.json`

保存稳定模式 ID 的顺序。刷新目录时只对仍存在的 ID 应用顺序；新增模式插到顶部。排序文件不能创造不存在的模式，也不能让失效目标自动映射到同尺寸模式。

### `driver-mode-hotkeys.json`

保存 `mode_id -> normalized hotkey`。持久化绑定和运行时 `RegisterHotKey` 集合分开：暂时不可见的模式保留磁盘绑定，但不进行系统注册。

## 13. Windows 注册表状态

本节只记录启动和兼容性状态。性能优化涉及的注册表路径、目标值和即时写入顺序见 [Windows 性能优化子系统](12-performance-optimization.md)。

开机启动的正式命令写入当前用户：

```text
HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ValStretch
```

值为带引号的当前 exe 完整路径；启用“自启动后最小化到托盘”时追加 `/silent`。它由 `autostart::synchronize()` 统一管理；启动文件夹和计划任务都不是受支持的第二实现。

任务管理器“启动应用”禁用 ValStretch 后，Windows 还会写入：

```text
HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run\ValStretch
```

仅重写 Run 值不足以重新启用该项目。用户在应用内重新开启自启动时，`autostart` 会删除本条目的禁用标记；键或值不存在视为无需处理，其他打开、删除或关闭错误显式返回。写入后还会回读确认 Run 命令完全相等且 StartupApproved 值确实不存在。

另一个阻塞源是当前 exe 的兼容性 `RUNASADMIN` 标记：

```text
HKCU\Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers
HKLM\Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers
```

这里的 value name 是当前 exe 完整路径。`autostart` 依次严格读取 HKCU、HKLM，只要值包含 `RUNASADMIN` 就拒绝启用并提示用户到“属性 -> 兼容性”取消“以管理员身份运行此程序”；读取本身失败也会显式上报，不能按“未设置”继续。程序只检测和指导，不自动删除用户或第三方设置的兼容性标记。ValStretch 常规启动不需要永久管理员兼容性标记；Monitor 路线在需要时单独要求提权。

`persist_settings()` 先原子保存 `settings.json`，再同步和验证注册表。因此注册表失败时设置文件可能已记录 `launch_at_startup=true`，但 UI 必须通过状态文案、运行日志和 Toast 明确说明“下次登录可能不会启动”、具体失败对象及同一开关的重试入口。应用启动时再次同步失败只影响下次登录，不得终止当前会话，也不得宣称自启已生效。临时目录中的 exe 会在写入 Run 前被拒绝。

## 14. 数据恢复原则

- 不要手工删除未恢复 journal 来“解除阻塞”；这会丢失恢复依据。
- 不要编辑稳定模式 ID 来指向看似同尺寸的模式；应在 UI 重新选择目标。
- 不要用顶层国服 INI 替代账户快照。
- 不要把 `settings.json` 中的缩放值视为驱动真相。
- 不要覆盖 `.valbak`，除非用户明确决定放弃最早原始配置。
- 性能优化写入失败后不要假设系统已回到原状态；刷新确认实际状态，处理错误点名的根因后再次拨动未生效项目。
- 处理 `settings.json` 或 `driver-mode-hotkeys.json` 的旧 schema/损坏 JSON 时，使用启动确认框隔离错误点名的单个文件；应用会保留 `.invalid-*` 诊断副本并创建全新默认文件。不要手动删除整个数据目录，也不要把 journal 当普通配置隔离。
