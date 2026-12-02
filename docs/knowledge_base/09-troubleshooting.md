# 排障手册

## 1. 排障原则

本项目禁止用 fallback 掩盖失败。排障应先确定具体状态域，再修复根因：

```text
用户症状
  -> 运行日志和可见错误
  -> 视图（自动/手动）与当前 phase
  -> 相关配置、journal 或驱动状态
  -> 最小只读诊断
  -> 根因一致的恢复操作
  -> 从明确入口重试
```

不要一开始删除所有 JSON、覆盖 INI、启用/禁用未知设备或重装全部驱动。尤其不要删除未恢复 journal，它是崩溃恢复的唯一证据。

## 2. 首先收集的信息

### 应用信息

优先在高级设置的运行日志下方点击「导出诊断报告」。若界面无法启动，在 exe 所在目录运行 `.\valstretch.exe --export-diagnostics "$env:TEMP\valstretch-report.zip"`（PowerShell）。这是只读导出，不会触发启动恢复，也不会修复故障。记录发生时间，用报告中的 `transaction_id` 对齐主程序和看门狗，再分别核对应用和恢复操作的结果；缺少结果不代表成功。报告内容和脱敏边界见[自动诊断与报告导出](13-diagnostics.md)。

- ValStretch 版本和构建来源。
- `mode`：自动还是手动。
- 问题发生时的 Monitor 自动 phase。
- 国服/国际服和启动器来源。
- 是否以管理员权限运行。

### 显示环境

- GPU 厂商和驱动版本。
- NVIDIA 控制面板 / NVIDIA App / AMD Software 版本。
- 主显示器、其他物理显示器和虚拟显示适配器。
- 原分辨率、刷新率、方向和多显示器排列。
- 是否在 Windows 设备管理器手动禁用过 Monitor。

### 文件状态

检查 ValStretch 状态目录：

```powershell
$vsDataDir = Join-Path $env:APPDATA 'valstretch'
Get-ChildItem -LiteralPath $vsDataDir -Force
```

不要在检查阶段修改文件。重点关注：

- `settings.json`
- `monitor-disable-transaction.json`
- `monitor-disable-auto-transaction.json`
- `manual-display-state.json`
- `custom-mode-registry.json`
- `driver-mode-hotkeys.json`

### 显示身份

在 Windows 仓库根目录执行只读探针：

```powershell
cargo run --bin display-probe
```

保留完整 JSON，重点看主 GDI source、Monitor instance、adapter vendor 和 NVIDIA/AMD 映射是否唯一。

## 3. 应用无法正常启动

### 症状：双击后没有窗口

可能原因：

- 已有实例在托盘运行，单实例检查阻止第二个实例。
- 设置文件解析/校验失败。
- 启动时正在处理遗留 Monitor 事务的提权或恢复。恢复失败会报告错误，但不等于主程序已退出；检查托盘、状态和日志。
- GUI 后端、字体或 Slint 构造失败。
- 登录早期 Explorer 托盘尚未就绪，或系统策略/安全软件持续拒绝托盘注册。

检查：

1. 查看系统托盘和任务管理器中的 `valstretch.exe`。
2. 查看原生“ValStretch 启动失败”对话框中的完整错误；开发诊断时也可从终端运行 exe。
3. 检查 `%APPDATA%\valstretch` 是否有 journal。
4. 打开 `settings.json`，确认 `schema_version`、完整字段、JSON 结构和绝对路径都符合当前版本。

处理：

- 已有实例时，从托盘“显示面板”或“退出”，不要反复启动。
- `settings.json` 或快捷键文件解析/校验失败时，使用启动对话框确认隔离。应用会保留 `.invalid-*` 诊断副本并创建全新默认文件；不要手动删除整个数据目录，也不要假装旧设置已迁移。
- Journal 恢复失败时先区分「记录版本不受支持」和「原设备无法匹配」，按[遗留 Monitor journal](#12-出现遗留-monitor-journal)处理，不能用隔离设置文件的办法处置恢复记录。

## 4. 找不到国服配置

### 可能原因

- 用户选择的不是 `live` 根或可识别上层根。
- 安装布局不在官方/WeGame 支持范围。
- `RiotLocalMachine.ini` 缺失或 `[UserInfo] LastKnownUser` 无效。
- 没有以 LastKnownUser UUID 开头的账户目录。
- 账户快照中的 `GameUserSettings.ini` 尚未生成。

### 检查

国服目录自动发现支持以下布局：

```text
Tencent Games\VALORANT\live
WeGameApps\rail_apps\VALORANT\live
<任意父目录>\无畏契约\live
<任意父目录>\无畏契约(2001715)\live
<任意父目录>\VALORANT(2001715)\live
```

确认目录结构：

```text
<live>\ShooterGame\Saved\Config\WindowsClient\RiotLocalMachine.ini
<live>\ShooterGame\Saved\Config\<UUID-suffix>\WindowsClient\GameUserSettings.ini
```

打开 `RiotLocalMachine.ini`，检查：

```ini
[UserInfo]
LastKnownUser=<UUID>
```

账户目录名称必须以前述 UUID 开头。

### 处理

1. 完全退出 VALORANT 和 Riot Client。
2. 文件不存在时不需要备份；若错误明确指出已有 INI 缺失整个目标配置节，才将该文件改名备份，不手工拼出配置节。
3. 启动国服并保存一次设置。
4. 正常退出游戏和客户端，等待文件落盘。
5. 在 ValStretch 高级设置重新选择 `live` 目录或自动检测。

顶层 `Config\WindowsClient\GameUserSettings.ini` 不能替代缺失账户快照。自动模式在找到账户快照后，也会将已存在的国服顶层文件纳入 cfg 检查；不要把它误认成另一服配置。

## 5. 找不到国际服配置

国际服根通常是：

```text
%LOCALAPPDATA%\VALORANT
```

目标文件：

```text
%LOCALAPPDATA%\VALORANT\Saved\Config\WindowsClient\GameUserSettings.ini
```

不要选择 Riot Games 安装目录代替用户本地配置目录。文件缺失时，正常启动对应国际服、保存设置并退出，让客户端生成标准顶层配置，然后重新检测。

## 6. 配置只读或写入拒绝

### 症状

- 自动模式在发现游戏 PID 后，尝试按用户目标修正 cfg 时报告文件或目录只读；这是配置警告，不是显示事务的开启门禁。
- 错误包含 `Access denied`、sharing violation 或 lock violation。

### 检查

```powershell
Get-Item -LiteralPath '<full-ini-path>' | Select-Object FullName,Attributes,IsReadOnly
Get-Item -LiteralPath (Split-Path -LiteralPath '<full-ini-path>') | Select-Object FullName,Attributes
```

同时确认 VALORANT、Riot Client、同步/安全软件是否持有文件。

### 处理

1. 完全退出游戏和客户端。
2. 只对错误明确指出的文件/父目录解除只读或修正 ACL。
3. 若错误指出文件被占用，先释放对应句柄；不要对整个游戏目录批量更改权限。
4. 回到同一个操作重新应用或开启自动模式。

不要在应用中加入无限重试或忽略写入错误。无限等待会让用户无法判断是否仍在事务中。

## 7. 应用拉伸后仍有黑边

先区分三个状态：

1. INI 中 `[/Script/ShooterGame.ShooterGameUserSettings]` 是否已将 `FullscreenMode` 设为 `0`（全屏）或 `1`（全屏窗口，两者均支持拉伸）且 `bShouldLetterbox=False`、`bLastConfirmedShouldLetterbox=False`（ValStretch 不向 INI 写入目标分辨率）。
2. Windows 桌面是否切到目标 4:3 分辨率。
3. GPU scaling 是否为全屏（NVIDIA 全屏幕 / AMD 整个面板）+ GPU。

检查 NVIDIA/AMD 高级设置的驱动读取结果和运行日志。若应用日志显示 GPU scaling 未成功，按驱动错误处理；不要把 INI 再改成其他窗口模式碰运气。

NVIDIA override (`0x67`) 是独立开关。用户可在高级设置显式开启；游戏退出和 ValStretch 退出不会替用户恢复或切换它。

## 8. Monitor 自动无法开启

常见预检阻塞：

| 原因 | 处理 |
|---|---|
| 未管理员运行 | 退出后以管理员身份重新启动 |
| 未设置目标模式 | 创建或登记目标，在列表点击“设为目标” |
| 目标 ID 已失效 | 刷新目录并重新显式选择，不按宽高恢复 |
| 引导 `1280x882` 无法创建 | 处理对应 NVIDIA/AMD 模式创建错误 |
| 遗留自动 journal | 以管理员身份重试开启；程序先恢复 Monitor 和桌面模式，成功后继续开启，失败则保留 journal 并报告根因 |
| 手动 Monitor 事务活动 | 返回手动页点击“启用 Monitor”并确认成功 |
| 手动桌面快照冲突 | 按 UI 引导显式恢复原始分辨率 |

开启成功只表示可以等待游戏，不代表本局设备状态已经通过复查。「允许修改 cfg」只控制游戏配置，不是显示事务的门禁：取消后不检查、修正或在游戏退出后重写 INI。勾选时才按游戏 PID 的区服证据检查文件；区服未知或冲突、未配置目录、读取或修正失败都记为警告，不中断 Monitor 和桌面流程。需要修正时按日志处理对应区服，不要借用另一服目录。

## 9. Monitor 自动停在“等待游戏窗口”

状态机要求同一 PID 的顶层窗口：

- 可见。
- 未最小化。
- 客户区至少 `640x480`。
- 连续三个样本稳定。

检查：

- 游戏是否仍停留在启动器而真正 Shipping 进程未创建窗口。
- 游戏窗口是否最小化、被挂起或启动崩溃。
- 日志中的 PID 是否仍存在。
- 60 秒内是否出现稳定客户区。

处理：让游戏正常创建并显示窗口；若本 PID 已失败，完全退出游戏后重新启动。失败 PID 在退出前不会重复尝试，这是防闪屏保护，不是轮询失效。

## 10. Monitor 自动停在“等待 1280x882”

状态机已精确应用 Windows 引导模式，但还要求游戏客户区连续三次成为 `1280x882`。

可能原因：

- 游戏没有采用新的全屏或无边框客户区尺寸。
- 配置协作状态被游戏或同步文件覆盖（只产生警告，不代表 Monitor 显示事务失败）。
- 驱动/Windows 回读模式发生变化。
- 游戏在引导阶段退出或卡死。

处理：

1. 等待本次流程自动超时并完整恢复，不要手动结束 ValStretch。
2. 完全退出游戏。
3. 若勾选「允许修改 cfg」，对照本局识别的区服、日志中的文件路径和用户选择，核对实际 INI 的 `[/Script/ShooterGame.ShooterGameUserSettings]`：全屏对应 `FullscreenMode=0`，全屏窗口对应 `1`；填充时 `bShouldLetterbox` 与 `bLastConfirmedShouldLetterbox` 都为 `False`，不填充时都为 `True`。全屏窗口加填充只是默认值；下拉框是目标，不是对文件的回读。
4. 配置检查不改分辨率来强制满足 `1280x882`。若取消了 cfg 修改，应检查游戏实际客户区，而不是按默认值改 INI。若允许修改且本局已生效，确认游戏退出、显示恢复成功、有本局的区服和目录且没有其他游戏 PID 时，程序才会再按同一目标写入并复查；仅关闭自动开关不触发退出重写。
5. 根据 UI 是本局失败还是监控已停止，按[下一节](#11-本局失败后不再自动重试)重试。

不要把 15 秒超时改成固定 sleep 或跳过客户区验证；这会在游戏尚未采用引导模式时切目标，造成不稳定结果。

## 11. 本局失败后不再自动重试

这是 `FailedForPid` 设计。应用失败后同一 PID 持续存在时，状态机等待它退出，避免每个 poll interval 重试 Monitor/分辨率切换。

处理流程：

1. 阅读该 PID 的首个根因错误。
2. 完全退出 VALORANT，确认该 PID 消失。
3. 修复配置、Monitor、权限或驱动问题。
4. 重新启动游戏生成新 PID。

不要把自动模式开关来回切换当作重试同一 PID 的方法。`FailedForPid` 不同于自动监控已停止：如果目标模式复查失败或恢复失败，线程会停止，重启游戏不足以重试。先按错误恢复遗留事务或刷新并重选目标，再重新开启自动模式。

### CONFIGRET 返回码对照

`CM_Disable_DevNode` / `CM_Enable_DevNode` / `CM_Get_DevNode_Status` 的失败码由 `monitor_device::describe_configret` 翻译为常量名、根因与引导（数值为十进制，与 cfgmgr32.h 的 `CR_*` 常量一致，windows crate 字面量由测试锁定）：

| 数值 | 常量 | 含义 |
| --- | --- | --- |
| 5 / 13 / 36 | CR_INVALID_DEVNODE / CR_NO_SUCH_DEVNODE / CR_DEVICE_NOT_THERE | 显示拓扑已变化，此前记录的 Monitor 实例失效 |
| 19 | CR_FAILURE | 配置管理器通用失败，无具体原因 |
| 23 | CR_REMOVE_VETOED | Windows 或运行中的组件否决了禁用/启用；接口不返回否决来源。常见于远程桌面、串流、录屏、覆盖层占用显示设备，或系统正在执行其他显示切换 |
| 40 | CR_NOT_DISABLEABLE | 该显示器或其驱动不允许禁用设备节点 |
| 42 | CR_QUERY_VETOED | 设备状态查询被否决 |
| 51 | CR_ACCESS_DENIED | 当前进程缺少管理员权限 |

实测案例：用户报告 `CM_Disable_DevNode ... CONFIGRET 23`，即 `CR_REMOVE_VETOED`——设备已通过 `DN_DISABLEABLE` 预检，但在禁用瞬间被系统或组件否决；引导用户关闭占用显示设备的软件后重启游戏，反复出现则重启 Windows。

## 12. 出现遗留 Monitor journal

### 手动 journal

文件：`monitor-disable-transaction.json`。目标是恢复本次禁用的 Monitor，不恢复桌面模式。

### 自动 journal

文件：`monitor-disable-auto-transaction.json`（**schema 2**）。恢复时按记录的实例恢复 Monitor；即使这一步失败，也会尝试恢复原桌面模式。程序用记录中 `display_source` 的 `monitor_device_path` **和** `monitor_instance_id` 匹配当前唯一的活动显示目标，然后在其当前 GDI 显示源上恢复原模式。此步骤**不读取 `custom-mode-registry.json` 来决定恢复目标**，也不要求 Windows 分配回原来的 `DISPLAYn`。

处理：

1. 保留原文件和诊断报告，确认没有另一个实例或看门狗正在恢复。**升级前如有遗留事务，先用生成记录的版本正常恢复，再更换 exe。** 若新版已报告旧 schema，不迁移、不补字段、不删除；用生成记录的版本恢复。旧版不可得或也恢复失败，保留记录和报告，联系开发者核对原显示器及桌面模式。
2. 对当前有效记录，以管理员身份启动 ValStretch，或在已提权的会话重新开启自动模式；两者走同一恢复入口。若没有匹配，确认原显示器已接回并启用；若有多个匹配，检查重复或复制显示连接，确认唯一目标后重试。更换接口或驱动后身份已变且无法核对时，不按型号、分辨率或 GDI 编号猜测。
3. 程序仅在恢复各步骤均成功后删除记录。只在设备管理器启用了一台 Monitor、或只看到桌面重新亮起，都不代表整个事务已恢复。

重新开启时，旧事务恢复成功才进入新会话的目标模式预检；恢复失败则停止，不能靠重建模式登记表解锁。

## 13. 恢复后桌面分辨率不正确

检查：

- 是否存在 `manual-display-state.json`：这表示手动模式的原桌面快照仍等待用户显式恢复。
- 是否存在自动 journal：在运行的一局中这属正常；本局结束后仍存在，才需检查恢复或记录清理是否报错。
- 用户是否在手动模式中主动切换后关闭应用；该模式设计上不会退出自动恢复。
- 显示拓扑、GDI device name 或目标 Monitor 是否在事务后发生改变。

处理：

- 手动快照：在 UI 点击“恢复原始分辨率”。
- 自动 journal：让启动恢复或 watchdog 完成，不手工猜原生模式。
- 自动事务遇到拓扑变化时按[物理显示源匹配步骤](#12-出现遗留-monitor-journal)重试，不要尝试把 `DISPLAYn` 改回旧编号。

### 切换后黑屏，或已拉伸又变回去

- **手动切换黑屏：** 切换报错或回读不符会触发回滚；若驱动回读成功但面板无画面，ValStretch **没有倒计时还原**。能在副屏操作时，从手动页点击「恢复原始分辨率」；若还存在手动 Monitor 事务，另点「启用 Monitor」。所有屏幕都不可用时，不盲操作或删除快照；可通过 Windows 启动设置的「启用低分辨率视频」先找回可见桌面，再回到手动页恢复并核对。
- **Monitor 自动模式：** 若已生效后异常，先切回游戏确认；持续异常则正常退出游戏，让程序执行恢复，不强杀主程序或看门狗。有遗留记录时按上一节处理。导出报告后，在 `findings.json` 的 `active_display_changes` 对照目标、桌面回读、游戏窗口和前台 PID。`Active` 期间约每秒只读采样，变化和每 30 秒的心跳写入历史，汇总只列变化；回读失败不等于确认模式已变，前台切换也不能证明是哪个程序或驱动造成黑屏。确认显示恢复后再开启自动模式重试。

## 14. 驱动模式列表为空或主显示映射失败

先运行 `display-probe`。常见原因：

- 当前主显示由虚拟显示适配器提供。
- NVIDIA/AMD 物理 GPU 映射到另一个非主 source。
- 活动 CCD path 与 Monitor PnP 映射不唯一。
- 对应厂商 DLL 不可加载。
- 驱动 API 返回空或拒绝当前 adapter。

解决方向是修复主显示拓扑、驱动安装或虚拟适配器配置。项目不会改用任意次显示器作为 fallback，因为那会在错误物理设备上创建/删除模式。

## 15. `nvcpl.dll` 加载失败

`nvcpl.dll` 不是 NVIDIA App 独有组件，传统 NVIDIA 控制面板同样提供。`nvcpl.rs` 按固定顺序探测四处，错误信息会列出全部候选路径和各自原因，先按该列表判断，不要默认“没装 NVIDIA App”。

复现探测顺序：

```powershell
$candidates = @(
  (Join-Path $env:ProgramFiles 'NVIDIA Corporation\NVIDIA App\NvCpl\nvcpl.dll'),
  (Join-Path $env:ProgramFiles 'NVIDIA Corporation\Control Panel Client\nvcpl.dll')
)
$regDir = try {
  Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\NVIDIA Corporation\Global\NvCplApi' -Name 'Path' -ErrorAction Stop
} catch { $null }
if ($regDir) { $candidates += (Join-Path $regDir 'nvcpl.dll') }
$candidates += (Join-Path $env:SystemRoot 'System32\nvcpl.dll')
$candidates | Select-Object -Unique | ForEach-Object {
  [pscustomobject]@{ Path = $_; Exists = Test-Path -LiteralPath $_ }
}
```

注册表键缺失属于正常情况（新驱动不再写入），只表示跳过第 3 个候选。

处理：

- 四处都不存在，或都报告 `0x8007007E` / `0x80070485`（模块或依赖 DLL 缺失）：重新安装 NVIDIA 显卡驱动并保留控制面板组件，或从 NVIDIA 官网安装 NVIDIA App。
- 文件存在但报告其他错误，例如 `0x80070005` 拒绝访问：这不是“未安装”，应修复/更新 NVIDIA 驱动与控制面板组件，并检查安全软件是否阻止该文件。
- 错误说明没有可探测的安装位置：`ProgramFiles`、注册表项与 `SystemRoot` 都不可读，先恢复 `ProgramFiles` 环境变量与注册表读取权限并重新登录 Windows。
- 错误指出已加载的 `nvcpl.dll` 缺少某个接口：按错误里给出的实际加载来源和路径更新对应组件（驱动/控制面板组件，或安装最新版 NVIDIA App），这是版本过旧而不是缺文件。
- 完成后完全重启 ValStretch，再刷新模式或缩放设置。

不要从互联网单独下载一个 `nvcpl.dll` 放到应用目录，这会破坏依赖解析和版本一致性。

## 16. NVIDIA 模式创建后 Windows 看不到

创建成功要求同时满足：

- CT Test/Save 成功。
- unsupported-resolution cache 发布和 flush 成功。
- NVAPI custom catalog 能枚举到唯一目标。
- `EnumDisplaySettingsW` 能枚举且 `CDS_TEST` 接受。

任何一层失败都不应登记所有权。按日志确定失败阶段，修复 NVIDIA 驱动及其控制面板组件后重试。不要只把 registry 手工添加一项让 UI 显示；那会制造无法应用或误删的所有权状态。

## 17. AMD 模式或缩放失败

检查：

- `display-probe` 的主显示 source 是否确实属于 AMD adapter。
- AMD Software/驱动是否完整。
- ADL2/ADLX 是否能重新枚举同一 display source。
- 是否存在虚拟主显示导致映射拒绝。

HDCP 修改成功但行为未变化时，按 UI 提示重启 Windows。不要在 ADL timing override 路径添加 `ADL2_Flush_Driver_Data` fallback；该调用在目标驱动上固定失败。

## 18. 全局快捷键无效

可能原因：

- 快捷键被系统或其他程序占用。
- 当前未处于手动视图（`mode != 1`）。
- 目标模式暂时不在当前主显示目录，因此绑定保留但未注册。
- 自动模式运行中，手动模式入口被锁定。
- 模式已删除，绑定已清理。

处理：

1. 打开快捷键编辑，选择其他组合并保存。
2. 刷新驱动模式，确认目标模式存在且不处于自动事务锁定。
3. 查看错误是否报告 `RegisterHotKey` 冲突。
4. 解除冲突后重新保存。

绑定更新失败会恢复旧集合；不要假设 UI 输入框显示的新组合已经持久化。

## 19. 托盘图标不出现

检查：

- Explorer 通知区域是否隐藏图标。
- `WinTray` 线程是否启动并仍存活。
- `Shell_NotifyIconW` 返回错误。
- `NOTIFYICONDATAW.cbSize` 是否在最近改动中被遗漏。
- 资源 ID 1 的图标是否在 MSVC 构建中嵌入。

不要用 `tray-icon` crate 替换作为快速修复；项目当前原生实现正是为了规避其 `cbSize=0` 问题。

## 20. Toast 裁切、抢焦点或出现在任务栏

检查最近改动是否破坏：

- `with_active(false)`。
- `with_skip_taskbar(true)`。
- `NOACTIVATE + TOOLWINDOW - APPWINDOW`。
- HWND 创建后 `GetDpiForWindow` 的物理尺寸计算。
- 最长 2 秒的 `VS-Toast` HWND 获取。

在 100%、125%、150% DPI 分别验证。不要在首次 `show()` 前用 Slint `scale_factor()` 代替 HWND DPI。

## 21. 构建时报 i18n key mismatch

构建报 `i18n key mismatch` 时，按错误列出的语言和相对 `zh-CN.toml` 的 `missing` / `extra` 对齐七份 TOML 的 key。若构建通过而**单测**报 `placeholder mismatch`，核对该语言对应文案的编号占位符及出现次数，语序可以不同。修正后运行 `cargo test --locked --no-default-features --lib i18n::tests`；仅重跑构建不会验证占位符。见 [UI 与 i18n](06-ui-and-i18n.md)。

## 22. Linux/WSL 构建卡在 fontconfig

原因是默认 feature 启用了 GUI，不是核心逻辑错误。使用：

```bash
cargo test --no-default-features --lib
```

或只做 Windows GNU 目标核心检查。不要把缺少 fontconfig 处理成启用另一种 GPU renderer；这违反项目约束，也不能验证 Windows GUI。

## 23. 发布脚本打包旧文件风险

怀疑 ZIP 或校验清单不是本次构建产物时：

1. 查看脚本退出码。
2. 确认 `target\dist\valstretch.exe` 的时间和版本。
3. 确认 `dist` 旧 ZIP 是否因删除失败被明确报告。
4. 按[发布脚本的校验边界](08-build-test-release.md#5-发布脚本)独立复算 ZIP 和包内 exe 两项 SHA-256，再分别与 `SHA256SUMS.txt` 比较；任一不符就不发布，处理失败原因后重新运行脚本。

不能在构建失败后手工复用旧 exe 冒充本次发布。

## 24. 现场报告模板

```text
ValStretch 版本：
Windows 版本：
GPU / 驱动 / NVIDIA 控制面板或 NVIDIA App / AMD Software：
主显示与其他显示设备：
视图（自动/手动）：
区服与启动器：
发生时 phase：
完整错误文案：
发生时间 / 诊断报告 / transaction_id（如有）：
运行日志相关段落：
%APPDATA%\valstretch 文件列表：
是否存在手动/自动 journal：
display-probe JSON：
复现步骤：
已执行的恢复操作及结果：
```

报告中应保留完整路径和硬件身份，但可根据需要脱敏 Windows 用户名。不要删掉 HRESULT、Win32 code 或错误链的内层原因。

## 25. 开机自启动未生效

先区分三类状态：

| 现象 | 根因/检查 |
|---|---|
| 开关开启但没有登录任务 | 在 Windows“任务计划程序”中检查 `ValStretch` 或 `ValStretch (Admin)` 是否存在，及任务计划程序服务是否运行 |
| 状态文案/运行日志报任务同步失败 | schtasks 创建、查询或删除失败；检查错误中指出的用户权限、任务计划程序服务、安全软件或组织策略 |
| 移动 exe 后任务仍指向旧目录 | 在应用内关闭再开启开机自启动，按当前 exe 路径重建登录任务 |
| 当前 exe 位于临时目录 | 登录启动路径不稳定；先把完整程序文件夹移到固定目录，再重新开启自启 |
| 登录时进程很快退出并显示托盘初始化错误 | Explorer/任务栏在有限重试窗口后仍未接受图标，或策略/安全软件阻止通知区域注册 |

排查：

1. 在高级设置关闭再重新开启“开机自启动”，观察状态、Toast 和完整运行日志。
2. 在“任务计划程序”确认对应用户任务存在，并查看任务上次运行结果。
3. 确认任务计划程序服务可用，当前用户权限允许创建或删除对应级别的任务，安全软件或组织策略没有拦截。
4. 若移动过 exe，再关闭并开启一次自启动，让任务记录新完整路径。
5. 退出并重新登录 Windows 验证；勾选托盘静默启动时，同时检查通知区域和任务管理器中的进程。
6. 若错误点名 `Shell_NotifyIconW(NIM_ADD)`，等待桌面和任务栏完全加载后重试；持续失败时在任务管理器重启“Windows 资源管理器”，并检查通知区域策略和安全软件。

任务同步失败不能中止 ValStretch 当前会话，因为它只影响下次登录；用户开关会恢复此前状态，设置文件不会记录失败的新值。错误必须指出失败的任务操作并引导回到同一开关重试。普通用户不能删除管理员级任务，需要以管理员身份运行后再关闭自启。任务计划程序是唯一受支持的启动来源。

## 26. 性能优化无法应用或读取

性能优化是即时写入模块，不创建或读取 `%APPDATA%\valstretch\performance-optimization.json`，也不会保存可恢复的原始设置。部分写入失败时，已经成功写入的项目不会自动恢复。

按错误阶段区分：

| 错误阶段 | 处理 |
|---|---|
| 读取 Windows 状态失败 | 检查错误点名的 HKCU 路径、电源 API、当前用户权限和安全软件；处理后点刷新 |
| 开关写入或复检失败 | 已成功写入的项目保持当前状态；按错误指引处理后点击刷新，确认实际值，再次拨动未生效的开关。没有单独的「应用」按钮 |
| Game Bar 控制器项显示未关闭 | 核对 `UseNexusForGameBarEnabled`，不要用 `Win+G` 是否可用判断该项 |

系统状态查询失败后，UI 只重新查询 Windows 实际状态，不查询快照文件。收集现场时保留完整错误链、Windows 版本、设备是否受组织管理，以及本次应用开始后的运行日志。实现合同见 [Windows 性能优化子系统](12-performance-optimization.md)。
