# Windows 性能优化子系统

> 实现模块：`src/performance.rs`
>
> UI 桥接：`src/app/settings_panel.rs`、`ui/app-window.slint`

本页记录性能优化页的系统边界、即时写入状态模型和失败处理规则。该功能只管理四组可读取、可复检的 Windows 设置，不代表通用的“游戏加速器”。性能优化不保存原始设置，不创建或读取 `performance-optimization.json`，也没有恢复事务。

## 1. 管理范围

| 优化项 | 查询条件 | 应用值 |
|---|---|---|
| Windows 游戏模式 | `AllowAutoGameMode == 1` 且 `AutoGameModeEnabled == 1` | 两个 DWORD 都写 `1` |
| 关闭控制器启动 Game Bar | `UseNexusForGameBarEnabled == 0` | 写 `0` |
| 关闭后台录制 | `GameDVR_Enabled == 0` 且 `AppCaptureEnabled == 0` | 两个 DWORD 都写 `0` |
| 高性能电源计划 | 当前计划 GUID 是 Windows 内置高性能计划 | `PowerSetActiveScheme` 切换到高性能 GUID |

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
- 不把性能优化状态合并进 `settings.json`，也不建立独立快照文件。
- 不根据缺失注册表值猜测一个“Windows 默认值”并写回；即时应用只写入目标值。
- 不提供绕过失败的静默 fallback，也不把写入动作当作生效证据。

## 3. 两层 UI 状态

每个优化项有两个不同的状态域：

| 状态 | 数据来源 | 含义 |
|---|---|---|
| `selected` | Slint 开关 | 当前开关目标值；拨动后立即请求写入对应 Windows 设置 |
| `active` | 注册表或电源 API 查询 | Windows 当前状态是否符合该项优化目标 |

拨动开关会立即触发对应后台写入。开关的 `selected` 是本次请求目标，`active` 是最近一次 Windows 实际状态；写入成功并复检后两者同步，失败时重新查询实际状态。一个项目的操作不会写入其他项目。

Windows 本身已经处于目标状态时，状态文字如实显示该状态；它不代表状态一定由 ValStretch 写入。

## 4. 即时应用流程

拨动一个开关后，后台线程执行：

```text
接收 option + enabled 目标
-> 只写入该项目的目标值
-> 精确复检对应 DWORD 或电源计划 GUID
-> 查询完整 Windows 状态
-> 将 active 状态同步回 UI
```

没有“空选择”操作；关闭某个开关会写入该项目定义的关闭目标。游戏模式关闭写入两个 `0`，控制器 Game Bar 和后台录制关闭优化时写入 `1`，高性能计划关闭时切换到 Windows 内置平衡 GUID `381b4222-f694-41f0-9685-ff5bb260df2e`。

如果中途写入或复检失败，已经成功写入的项目不会自动恢复。错误必须包含失败设置、期望值、实际值或系统原因，并指导用户检查 Windows 组策略、安全软件、注册表权限或电源计划；处理完成后点击刷新，再次拨动对应开关重试。刷新也失败时，保留当前错误和运行日志供排查。

## 5. 线程与页面合同

`query_status()`、`set_option()` 和失败后的状态刷新都必须在 `std::thread::spawn` 中执行。后台线程只持有 Slint weak handle，通过 `upgrade_in_event_loop` 更新属性、日志和 Toast；不得阻塞 UI event loop。

页面结构固定为一个外层页面卡片，四个项目是无框分隔行。页面不提供“应用所选”或独立“恢复原始设置”按钮；开关本身就是唯一写入入口。

应用进行中锁定刷新和四个开关，避免并发写入。失败后尽力重新查询系统状态；已成功写入的设置不回滚。成功应用后，`selected` 同步为查询到的 Windows 实际状态。

## 6. 修改清单

修改性能优化子系统时至少同步检查：

1. `PerformanceOption` 中的每个项目是否都有一致的查询、写入和复检逻辑。
2. 查询条件、应用值和复检条件是否一致。
3. 拨动一个项目时是否完全不写入其他项目。
4. 部分写入失败时是否保留已成功写入的项目，不伪造回滚成功。
5. 失败提示是否包含根因、对象和刷新后再次拨动开关的指引。
6. Slint 的 `selected`、`active` 是否仍分离且不被当成持久状态。
7. 所有系统操作是否仍在后台线程。
8. `src/ui_contract_tests.rs` 的 UI 契约测试是否同步。
9. 用户文档是否准确描述 Game Bar 和 `Win+G` 的边界。

## 7. 测试矩阵

核心单元测试应覆盖：

- 选中项目即时写入，未选项目不变。
- 缺失注册表值在即时写入时创建。
- 中途写入失败后不恢复已经写入的设置。
- 写入成功但回读无变化时报告失败且不回滚。
- 开关关闭时写入明确的关闭目标，不依赖原始状态。
- 高性能电源 GUID 规范化和非法 GUID。
- Game Bar 控制器 value 的创建和应用。

UI 契约应锁定后台线程、无快照/恢复 API、无应用按钮、四个开关独立触发即时写入，以及失败不回滚。
