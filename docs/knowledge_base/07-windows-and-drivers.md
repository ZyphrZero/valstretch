# Windows 与驱动集成

## 1. 为什么必须区分多个显示身份

Windows 图形栈中“显示器”不是一个对象。ValStretch 同时接触：

```text
GPU adapter
  └─ CCD display path
       ├─ source / target ID
       ├─ GDI device name（如 \Device\Video...）
       ├─ Monitor PnP device path / instance ID
       └─ vendor-specific display ID
```

不同 API 返回的名称、ID 和生命周期并不相同。`display_target.rs` 负责只读建图；`display.rs` 负责 GDI 模式；`monitor_device.rs` 负责 Monitor devnode；`driver_modes.rs` 负责以 vendor + GDI source 为边界的模式目录。

不允许用以下近似替代精确映射：

- 当前显示器数组的第一个元素。
- 同一宽高的任意刷新率。
- “最大分辨率”作为原始桌面模式。
- Monitor device path 作为驱动自定义模式的所有权主键。
- 配置文件里的 Monitor index 作为 Windows 设备身份。

## 2. `display_target` 探针

`display_target::probe_active_display_targets()` 建立：

- 活动 CCD adapter/source/target。
- GDI 显示设备名。
- Monitor PnP identity 和 instance ID。
- adapter LUID、vendor、registry key。
- NVIDIA display ID 或 AMD 可用显示源。

`ProbeMapping<T>` 明确表示映射成功、缺失或歧义。调用方必须处理歧义错误，不应把 `None` 转换成第一个候选。

`display-probe` 是只读诊断入口：

```powershell
cargo run --no-default-features --bin display-probe
```

若目标平台需要 GUI feature 才能解析 target，应在 Windows 下使用：

```powershell
cargo run --bin display-probe
```

输出用于报告当前活动显示路径、Monitor PnP、GDI 名称、adapter 和 NVIDIA 映射；它不会创建或删除模式。

## 3. GDI 模式与完整快照

### 模式应用

`display.rs` 通过 `EnumDisplaySettingsW` 和 `ChangeDisplaySettingsExW`：

1. 按明确 GDI device name 读取模式。
2. 可选执行 `CDS_TEST` 验证驱动是否接受。
3. 提交精确 `DEVMODEW`。
4. 回读并比较关键字段。

精确验证字段包括：

- device name
- `dmPelsWidth` / `dmPelsHeight`
- `dmBitsPerPel`
- `dmDisplayFrequency`
- flags
- orientation
- position
- `dmDisplayFixedOutput`（恢复时允许驱动规范化该字段）

### `DisplayModeSnapshot`

桌面恢复必须使用完整快照。只保存宽高会丢失：

- 多显示器坐标。
- 色深。
- 刷新率。
- 方向。
- flags。
- 设备选择。

Monitor 自动 journal 和手动桌面状态文件各自保存快照，不能互相借用。

## 4. Monitor devnode

`monitor_device.rs` 使用 Windows SetupAPI/Config Manager 处理 Monitor class devnode。

### 枚举合同

自动/手动事务只考虑：

```text
present == true && started == true
```

操作前已经 disabled 的 Monitor 不加入本次恢复列表。自动路线要求所有 present Monitor 都是 started；发现手动禁用状态时，本局在 journal/显示变化前失败，提示用户先在设备管理器重新启用并完全退出游戏。

### 权限

禁用/启用 Monitor 通常需要管理员权限。`process_is_elevated()` 在 Monitor 自动预检阶段检查；权限不足时由 UI 弹出明确的 UAC 是/否确认。用户确认后通过 `ShellExecuteW("runas", ...)` 启动同一 exe，旧实例退出并释放单实例锁，管理员实例继续启动；拒绝或 UAC 启动失败时取消操作并保留准确原因，不得部分禁用或伪造成功。

### 恢复

- 手动路线按 journal 中的逆序恢复。
- 自动路线先逆序恢复 Monitor，再恢复桌面模式。
- 单项失败不阻止其他设备。
- 任何失败都保留 journal。

## 5. NVIDIA 集成

### 两条 DLL 路径

| 目的 | 模块 | DLL/接口 |
|---|---|---|
| 显示目标枚举和 GPU 全屏缩放 | `nvapi.rs` / `scaling.rs` | `%SystemRoot%\System32\nvapi64.dll` |
| 控制面板 API 缩放设置和 CT custom timing | `nvcpl.rs`（定位/加载）+ `scaling.rs` / `custom_resolution.rs`（调用） | `nvcpl.dll`，按下表顺序探测；custom timing 缺少 CT 能力时由 NVAPI 保存 catalog |

`nvcpl.dll` 不是 NVIDIA App 独有组件：传统 NVIDIA 控制面板同样提供它。`nvcpl.rs` 是唯一的定位/加载/符号绑定入口，按固定顺序探测四处，重复路径只探测一次：

| 顺序 | 来源标签 | 位置 |
|---:|---|---|
| 1 | NVIDIA App | `%ProgramFiles%\NVIDIA Corporation\NVIDIA App\NvCpl\nvcpl.dll` |
| 2 | NVIDIA 控制面板 | `%ProgramFiles%\NVIDIA Corporation\Control Panel Client\nvcpl.dll` |
| 3 | NVIDIA 驱动注册表登记目录 | `HKLM\SOFTWARE\NVIDIA Corporation\Global\NvCplApi\Path` + `\nvcpl.dll` |
| 4 | Windows 系统目录 | `%SystemRoot%\System32\nvcpl.dll` |

第 3 项是 NVIDIA 控制面板 API 官方文档记录的定位方式；新驱动不再写入该键属于正常情况，缺键只表示继续探测下一处，不算失败。因此只安装了驱动 + 控制面板、没有 NVIDIA App 的机器同样可用。

加载仍必须经 `NvCplLibrary::load_first_usable()` 按调用方能力走：

```text
LoadLibraryExW(
  LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32
)
```

这样依赖 DLL 从固定目录和系统目录解析，避免当前工作目录或 PATH 注入。不要在业务模块里另写硬编码路径或绕过该加载器。

错误分类是显式的：每个候选位置的存在性、导出能力、初始化与加载错误都保留，全部失败时把所有候选路径和原因合并上报；custom timing 仅在明确确认 CT 能力不可用时记录并使用公开 NVAPI catalog 路径，不伪造 Windows cache 发布成功。引导按两类分流：

- **全部候选都属于“文件不存在 / `0x8007007E`（MOD_NOT_FOUND）/ `0x80070485`（DLL_NOT_FOUND）”**：才给安装引导——重新安装 NVIDIA 显卡驱动并保留控制面板组件，或从 NVIDIA 官网安装 NVIDIA App，完成后重启 ValStretch。
- **存在任何其他失败（例如 `0x80070005` 拒绝访问）**：引导修复/更新 NVIDIA 驱动与控制面板组件并检查安全软件，**不得**声称未安装 NVIDIA App。

两种特殊情况：连一个候选位置都无法探测（`ProgramFiles`、注册表项与 `SystemRoot` 都不可读）时，错误直接说明没有可探测的安装位置，并要求恢复 `ProgramFiles` 后重新登录 Windows；已加载的 `nvcpl.dll` 缺少某个导出时，错误必须点明实际加载来源标签与路径，判定为组件版本过旧并指向更新驱动/控制面板组件或安装最新版 NVIDIA App，不能让用户去修一个并不相关的组件。

### NVIDIA 缩放设置

高级设置中的三个概念：

| 概念 | 驱动 setting | 语义 |
|---|---:|---|
| 缩放模式 | `0x66` | 纵横比/无缩放/全屏幕/整数缩放 |
| 缩放设备 | 同一缩放配置 | GPU 或屏幕 |
| 覆盖模式 | `0x67` | 覆盖由游戏和程序设置的缩放模式 |

关键边界：

- `apply_fullscreen_scaling()` 先通过 NVAPI 将每个显示目标的 per-target scaling 设为 GPU 全屏；随后尽力同步 `0x66` 的全屏 + GPU。NVAPI 已成功而 `0x66` 同步失败时，结果仍是成功并带有警告，不得把核心缩放伪装成失败。
- 游戏启动、退出、关闭自动模式和 ValStretch 退出不自动切换 `0x67`。
- 高级设置开关直接读写 `0x67`，写入失败必须回滚 UI。
- 启动和进入高级设置时优先以驱动读取值同步 UI。
- `nvcpl.dll` 只能经 `nvcpl.rs` 的加载器取得，写入后必须执行 commit。
- 固定 `gpu_index=0`、`display_index=0` 是当前实现合同，不自行改成猜测的索引。
- 启动读取失败的提示指向 NVIDIA 驱动与控制面板组件（NVIDIA 控制面板或 NVIDIA App），并复用底层错误已给出的处理步骤，不叠加可能与根因冲突的安装引导。

传统自动路线的 NVAPI 核心缩放失败是非致命的，但 UI 必须说明可能仍有黑边，并引导用户手动检查显卡/显示器缩放；核心成功而 `0x66` 同步失败时必须单独显示警告，提示更新/修复 NVIDIA 驱动及控制面板组件后重试。Monitor 自动模式的核心显示事务失败则按状态机恢复，不可用缩放失败消息掩盖 Monitor/模式失败。

## 6. NVIDIA 驱动自定义模式生命周期

创建由控制面板 API（`nvcpl.dll`）的 CT API 计算和保存 timing：

```text
NvCplApiCTCalc
  -> CT Test / Save
  -> AddUnsupportedResolutionToCache
  -> FlushUnsupportedResolutionCacheToStorage
  -> RefreshPersistedUnsupportedResolutionsCache
  -> NVAPI custom catalog + EnumDisplaySettings/CDS_TEST 验证
```

创建优先使用 CT：由驱动完成 AUTO timing 计算与硬件测试，并通过 `AddUnsupportedResolutionToCache` / `Flush...` / `Refresh...` 发布逻辑分辨率；任一步失败都会记录已完成阶段，清理时提示 cache 可能残留。缺少完整 CT 能力时使用公开 NVAPI `GetTiming` / `TryCustomDisplay` / `SaveCustomDisplay` 保存 custom catalog，并恢复 trial。保存后重新枚举或所有权确认失败时按实际 backend 清理本次保存项；模式只在 NVAPI catalog、尚未出现在 Windows 目录时，则保留 catalog、registry 和 backend，要求用户在 NVIDIA Control Panel 测试、保存后刷新。cache 补发只绑定 Init、Add/Flush/Refresh 和 Close，不会因缺少 CT 计算/删除导出而失败。历史 registry 来源未知时，发布只做无破坏的 cache 尝试；删除只针对 NVAPI 精确 fingerprint，并提示旧 CT cache 可能需要手动清理。

逻辑尺寸和后端 timing 尺寸可能不同，例如逻辑 `1980x1440` 对应后端扫描尺寸 `1984x1440`。缓存始终写逻辑尺寸。AUTO timing policy 拒绝时立即失败，不改用手算公式假装成功。

删除使用 `NvCplApiCTDelete`，同时清理对应 unsupported-resolution cache，避免只删 NVAPI timing 后 Windows 仍显示残留模式。

旧版本只存在 custom catalog、未发布到 Windows 目录的模式，应用前可以补发 cache；没有唯一新增项或验证不一致时不取得所有权，也不清理可能属于其他程序的模式。

## 7. AMD 集成

### AMD 驱动自定义模式

`amd_adl.rs` 使用 ADL2 timing override：

1. 通过 `ADL2_Display_ModeTimingOverrideX3_Get` 让驱动生成完整 timing。
2. 原样把返回的 `ADLDisplayModeInfoX2` 交给 `ADL2_Display_ModeTimingOverrideX2_Set`。
3. 创建后销毁 ADL context，再创建新 context 重新枚举验证持久化。
4. 删除同样按精确 fingerprint。

现代 AMD 驱动的 Set/Delete 会立即持久化；该路径的 `ADL2_Flush_Driver_Data` 固定返回错误，因此生产代码不调用 flush，也不把 flush 失败转换成“尝试成功”。

### AMD scaling

`amd_adlx.rs` 通过 ADLX 读取/写入：

- scaling mode：保持纵横比、整个面板、居中。
- GPU scaling。
- integer scaling。
- HDCP。

HDCP 变更由驱动接受后，UI 文案必须提示重启 Windows。配置读写失败时保留驱动值并回滚 UI 属性。

### 显示源映射

AMD 需要把 ADL adapter/display source 映射到当前主 GDI source。若当前主显示是虚拟显示适配器而 AMD 物理源不是主显示，GUI 刷新应明确报告“无法精确映射当前主显示源”，不是把另一个源当作主显示 fallback。

## 8. `driver_modes` 统一语义

驱动模式目录向 UI 提供统一的 `DriverModeCatalog`，但下层行为仍区分 NVIDIA、AMD 和 Windows 既有模式。

### 模式身份

稳定身份包含：

- GPU vendor。
- GDI display source。
- 宽、高。
- 色深。
- 精确刷新率。
- Windows 应用频率/后端身份。

刷新率比较允许驱动上报误差 `0.05Hz` 用于“使用中”标记，但创建、解析和删除不能把不同刷新率视为同一模式。

### 所有权

| 类型 | UI 标签 | 删除行为 |
|---|---|---|
| ValStretch 创建 | `ValStretch` | 确认后删除驱动模式并注销 |
| 驱动已有且由用户登记 | `驱动已有` | 从列表移除只注销，不删驱动模式 |
| 外部驱动自定义模式 | `外部` | 二次确认后才允许实际删除 |

当前 active 模式禁用应用和删除按钮。删除 API 也要刷新当前模式并拒绝删除 active，不能只依赖 UI 状态。

## 9. 禁止 GPU 渲染与显卡缩放的区别

项目规则中的“禁止使用 GPU 渲染路径”指 GUI 渲染器：Slint 必须走 software renderer。它不等于禁止显卡负责游戏画面缩放。

允许：

- NVIDIA GPU scaling。
- AMD GPU scaling。
- GPU 驱动 custom timing。

禁止：

- Slint wgpu/femtovg/Skia renderer。
- 为 UI 动画新增 GPU compositing 依赖。
- 把 GPU 缩放失败隐藏成 UI renderer 的备用路径。

## 10. 低层加载与安全边界

- DLL 路径必须固定且错误带完整路径。
- 仅加载需要的导出函数，检查返回状态。
- 厂商 ABI 错误不能被转换为空目录。
- 写入操作前验证目标显示身份和模式唯一性。
- 不修改 Display Adapter devnode 代替 Monitor devnode。
- 不写私有注册表键模拟驱动 UI；使用官方接口或明确失败。
- 所有外部操作都应在 journal/内存回滚边界内完成。
