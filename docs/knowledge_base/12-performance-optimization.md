# Windows 性能优化子系统

> 实现模块：`src/performance.rs`
>
> UI 桥接：`src/main.rs`、`ui/app-window.slint`
>
> 持久化文件：`%APPDATA%\valstretch\performance-optimization.json`

本页记录性能优化页的系统边界、状态模型、快照事务和失败恢复规则。该功能只管理四组可读取、可复检、可精确恢复的 Windows 设置，不代表通用的“游戏加速器”。

## 1. 管理范围

| 优化项 | 查询条件 | 应用值 | 原值来源 |
|---|---|---|---|
| Windows 游戏模式 | `AllowAutoGameMode == 1` 且 `AutoGameModeEnabled == 1` | 两个 DWORD 都写 `1` | 当前用户注册表 |
| 关闭控制器启动 Game Bar | `UseNexusForGameBarEnabled == 0` | 写 `0` | 当前用户注册表 |
| 关闭后台录制 | `GameDVR_Enabled == 0` 且 `AppCaptureEnabled == 0` | 两个 DWORD 都写 `0` | 当前用户注册表 |
| 高性能电源计划 | 当前计划 GUID 是 Windows 内置高性能计划 | `PowerSetActiveScheme` 切换到高性能 GUID | `PowerGetActiveScheme` |

注册表位置：

```text
HKCU\Software\Microsoft\GameBar\AllowAutoGameMode
HKCU\Software\Microsoft\GameBar\AutoGameModeEnabled
HKCU\Software\Microsoft\GameBar\UseNexusForGameBarEnabled
HKCU\System\GameConfigStore\GameDVR_Enabled
HKCU\Software\Microsoft\Windows\CurrentVersion\GameDVR\AppCaptureEnabled
```

控制器项目只关闭“允许控制器打开 Game Bar”入口。它不卸载 Game Bar，不禁用 `Win+G`，不删除系统包，也不停止任何服务。

## 2. 明确不做的事

- 不在启动 ValStretch、打开页面或退出程序时自动修改系统。
- 不设置进程优先级、CPU affinity、定时器分辨率或网络参数。
- 不停止 Windows 服务，不注入游戏进程，不修改 VALORANT 文件。
- 不把性能优化状态合并进 `settings.json`。
- 不根据缺失注册表值猜测一个“Windows 默认值”用于恢复。
- 不提供绕过失败的静默 fallback，也不把写入动作当作生效证据。

## 3. 三层 UI 状态

每个优化项有三个不同的状态域：

| 状态 | 数据来源 | 含义 |
|---|---|---|
| `selected` | Slint 开关 | 用户当前编辑、尚未应用的草稿 |
| `applied` | `PerformanceStatus.managed_selection` | 当前性能快照实际管理的组合 |
| `active` | 注册表或电源 API 查询 | Windows 当前状态是否符合该项优化目标 |

拨动开关只能改变 `selected`。状态文字、图标和颜色必须继续读取 `active` 与 `applied`，直到后端应用成功并返回新状态。绿色强调的条件是 `applied && active`；Windows 本身已经处于目标状态但未被本次事务管理时，状态文字仍如实显示，但不能用绿色暗示它由 ValStretch 应用。

成功查询时，快照存在性只有一个真相来源：

```rust
status.managed_selection.is_some()
```

`query_snapshot_available()` 只用于系统状态读取失败后的降级错误路径，让 UI 仍知道是否存在可重试的快照；它不是 `PerformanceStatus` 中的第二个持久状态。

## 4. 快照数据合同

首次应用前，`PerformanceSnapshot` 只记录本次选中项目的精确原值：

```text
schema_version = 1
allow_auto_game_mode
auto_game_mode_enabled
game_bar_controller_enabled
game_dvr_enabled
app_capture_enabled
active_power_scheme
```

每个注册表原值使用 `DwordSnapshot { existed, value }`。`existed=false` 与 `existed=true, value=0` 含义不同：前者恢复时删除该 value，后者恢复时写回 `0`。成对设置必须同时存在或同时缺失，损坏、未知字段、未知 schema 或不完整字段组合都显式失败。

快照保存流程为：

```text
创建父目录
-> 以 create_new 创建同目录临时文件
-> 序列化严格 JSON
-> flush / sync_all
-> 原子替换正式快照
```

快照不是普通偏好设置。不要由 `Settings::load()` 补齐，不要在退出时统一删除，也不要在读取失败时重建空快照。

## 5. 首次应用事务

首次应用非空组合：

```text
读取所选项目精确原值
-> 写入快照
-> 应用所选设置
-> 逐项回读验证
-> 查询完整 Windows 状态
-> 返回 managed_selection = Some(selection)
```

写入或复检失败时，按恢复顺序写回快照。回滚成功后删除快照，并返回包含“已恢复全部原始设置”的失败；回滚或复检原值失败时保留快照，合并应用错误和恢复错误，指导用户处理后再次点击“应用所选”。

没有现有快照时提交空组合属于无效操作，后端明确拒绝，不创建快照。

## 6. 调整或清空组合

已有快照时不能直接覆盖。重配置顺序固定为：

```text
完整写回旧快照
-> 复检全部旧原值
-> 删除旧快照
-> 若新组合为空：结束事务
-> 若新组合非空：按首次应用流程建立新事务
```

旧组合写回失败时停止，保留旧快照，不应用新组合。旧组合已成功恢复但新组合应用失败时，错误必须明确区分这两个阶段。

清空组合成功后返回 `managed_selection = None`。UI 通过 `unwrap_or_default()` 显示四个开关未选中，但不能把“空选择”伪装成仍存在的已应用事务。

## 7. 写回与复检

恢复顺序优先处理电源计划，再逆序处理注册表设置。每个原值都必须回读：

- 原来存在：实际值必须等于快照 DWORD。
- 原来不存在：对应 value 必须仍不存在。
- 电源计划：规范化后的当前 GUID 必须等于快照 GUID。

任一写回或复检失败都保留快照。错误需要包含失败设置、期望值、实际值或系统原因，并指导用户检查 Windows 组策略、安全软件、注册表权限或电源计划后，从性能页再次点击“应用所选”。

## 8. 线程与页面合同

`query_status()`、`apply()` 和失败后的快照查询都必须在 `std::thread::spawn` 中执行。后台线程只持有 Slint weak handle，通过 `upgrade_in_event_loop` 更新属性、日志和 Toast；不得阻塞 UI event loop。

页面结构固定为一个外层页面卡片，四个项目是无框分隔行。页面只提供“应用所选”，不提供独立“恢复原始设置”按钮。应用按钮在以下任一条件成立时可用：

- 存在性能优化快照；
- 草稿至少选择一项。

应用进行中锁定刷新、四个开关和应用按钮，避免并发事务。失败后尽力重新查询系统状态；系统状态查询仍失败时单独查询快照存在性，保留用户可重试入口。

## 9. 修改清单

修改性能优化子系统时至少同步检查：

1. `PerformanceSelection`、`PerformanceSnapshot::selection()` 与快照字段是否一一对应。
2. 查询条件、应用值和复检条件是否一致。
3. 原值“不存在”是否仍能精确往返。
4. 调整组合是否先完整恢复旧快照。
5. 清空组合是否返回 `managed_selection=None` 并删除快照。
6. 写回失败是否保留快照并提供可执行引导。
7. Slint 的 `selected`、`applied`、`active` 是否仍分离。
8. 所有系统操作是否仍在后台线程。
9. `src/lib.rs` 的 UI 契约测试是否同步。
10. 用户文档是否准确描述 Game Bar 和 `Win+G` 的边界。

## 10. 测试矩阵

核心单元测试应覆盖：

- 原值存在、原值不存在和原值本来已符合优化条件。
- 四项组合应用与精确恢复。
- 旧组合缩减、替换和全部取消。
- 中途写入失败后的逆序回滚。
- 写入成功但回读无变化时保留快照。
- 快照未知字段、未知版本和成对字段缺失。
- 高性能电源 GUID 规范化和非法 GUID。
- Game Bar 控制器 value 的创建、应用、删除恢复。

UI 契约应锁定后台线程、单一快照命名、无独立恢复按钮、应用按钮门禁，以及草稿不会提前改变状态颜色和文案。
