# Windows 与驱动集成

## 1. 为什么必须区分多个显示身份

Windows 图形栈中“显示器”不是一个对象。ValStretch 同时接触：

```text
GPU adapter
  └─ CCD display path
       ├─ source / target ID
       ├─ GDI device name（如 \\.\DISPLAY1）
       ├─ Monitor PnP device path / instance ID
       └─ vendor-specific display ID
```

不同 API 返回的名称、ID 和生命周期并不相同。`display_target.rs` 负责只读建图；`display.rs` 按当前 GDI 名操作桌面；`monitor_device.rs` 按实例 ID 操作 devnode；`driver_modes.rs` 在主显示源的目录内解析模式，归属规则见下文。

不允许用以下近似替代精确映射：

- 当前显示器数组的第一个元素。
- 同一宽高的任意刷新率。
- “最大分辨率”作为原始桌面模式。
- 只凭 GDI 编号认领另一台物理显示器的登记模式，或按曾经相同的编号恢复桌面。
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

该二进制不要求 `gui` feature；实际读取 Windows 显示路径需在 Windows 运行。输出包括 Monitor PnP、GDI 名称、adapter 和 NVIDIA 映射；它不会创建或删除模式。

## 3. GDI 模式与完整快照

### 模式应用

`display.rs` 通过 `EnumDisplaySettingsW` 和 `ChangeDisplaySettingsExW`：

1. 按明确 GDI device name 读取模式。
2. 可选执行 `CDS_TEST` 验证驱动是否接受。
3. 提交精确 `DEVMODEW`。
4. 回读并比较关键字段。

切换已有模式时回读宽、高、色深和频率，不验证肉眼是否有画面。恢复完整快照还要核对设备与布局；区分应用与恢复两套比较规则：

- device name
- `dmPelsWidth` / `dmPelsHeight`
- `dmBitsPerPel`
- `dmDisplayFrequency`：应用时允许整数回读比目标低 1 Hz（目标 ≥24 Hz）；恢复时双方均 ≥23 Hz 可相差 1 Hz，用于 Windows 的分数刷新率别名
- flags
- orientation
- position
- `dmDisplayFixedOutput`（恢复时允许驱动规范化该字段）

### `DisplayModeSnapshot`

Monitor 自动和手动桌面模式恢复使用完整快照；传统 cfg 路线只记录宽高，不具备同样的恢复能力。只保存宽高会丢失：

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

- 手动批量禁用先记录**全部 present** 设备，只对其中 started 的设备执行禁用。逐台开关可更新指定设备在手动 journal 中的恢复目标。
- 自动路线在发现 PID 后要求**全部 present 设备均已 started**。若不满足，本局在创建 journal 和切换显示之前失败；应先启用报错设备、完全退出游戏再重试。`Active` 阶段允许临时切换事务内设备，但不会改原始恢复目标。

### 权限

`process_is_elevated()` 检查权限。不足时先显示 **ValStretch 自己的确认框**，选「否」是正常取消；选「是」才通过 `ShellExecuteW("runas", ...)` 请求 Windows 提权。只有启动管理员实例成功，旧实例才退出并释放锁。拒绝系统 UAC 或启动失败会报告错误，此次操作尚未修改设备。

### 恢复

- 两条路线都逆序对照 journal 与当前 present 列表；目标为 started 且当前未启动才启用。已不再 present 的原设备使用的是非持久禁用，无需再启用旧实例；不会操作一台新设备来代替它。
- 自动路线即使启用某设备失败，仍尝试其余设备及桌面恢复。桌面要求 schema `2` 所存接口路径和实例 ID 唯一匹配活动目标，再将快照中的 GDI 名换为当前名。桌面身份缺失或歧义时不能套用 registry 的 GDI 匹配规则；保留 journal 并合并报告错误。

## 5. NVIDIA 集成

### 两条 DLL 路径

| 目的 | 模块 | DLL/接口 |
|---|---|---|
| 显示目标映射、custom catalog 和 GPU 全屏缩放 | `nvapi.rs` / `scaling.rs` | `LoadLibraryA("nvapi64.dll")`，按文件名加载，未限定为 System32 绝对路径 |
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

这组搜索标志用于 `nvcpl.dll`，不能据此推断 NVAPI 的搜索范围。生产调用方在每个候选上绑定本能力所需的导出并检查 `NvCplApiInit`；`NvCplLibrary::load()` 只在测试编译，能加载文件不等于能执行缩放或管理 timing。

加载器保留各候选的存在性、导出、初始化和加载错误，全部失败时返回所有路径和原因。缩放调用不换后端；custom timing 对此错误的处理见下一节。加载错误的引导按两类分流：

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
- 启动和进入高级设置时，只有 `0x66` 与 `0x67` 都读取成功才同步 UI；部分读取成功不单独采用，整组标为不可用。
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

`prepare_backend()` 优先打开 CT 会话。**实现边界：** `NvCplSession::open()` 返回任何错误都会记录警告并转公开 NVAPI（`GetTiming` / `TryCustomDisplay` / `SaveCustomDisplay`）；不是只在确认缺组件时才转。CT 会话打开后若 AUTO timing 计算或测试失败，不会改走另一条路径。工程上不得把该分支扩展为掩盖权限、初始化或写入错误的通用 fallback。

驱动已保存但 Windows 验证未通过时，CT 分支尝试清理本次保存项并报错；公开 NVAPI 分支可保留 catalog 和 registry，明确报告 Windows 尚未发布，要求用户在 NVIDIA 控制面板测试、保存后刷新。补发 cache 只绑定 Init、Add/Flush/Refresh 和 Close，无须 CT 计算或删除导出。

逻辑尺寸和后端 timing 尺寸可能不同，例如逻辑 `1980x1440` 对应后端扫描尺寸 `1984x1440`。缓存始终写逻辑尺寸。AUTO timing policy 拒绝时立即失败，不改用手算公式假装成功。

删除按实际 backend 进行：CT 使用 `NvCplApiCTDelete` 并清理对应 cache；公开 NVAPI 按精确 fingerprint 删除 catalog 项。历史条目的来源未知时，不能承诺已清理旧 CT cache。

旧版本只存在 custom catalog、未发布到 Windows 目录的模式，应用前可以补发 cache；没有唯一新增项或验证不一致时不取得所有权，也不清理可能属于其他程序的模式。

## 7. AMD 集成

### AMD 驱动自定义模式

`amd_adl.rs` 使用 ADL2 timing override：

1. 通过 `ADL2_Display_ModeTimingOverrideX3_Get` 让驱动生成完整 timing。
2. 原样把返回的 `ADLDisplayModeInfoX2` 交给 `ADL2_Display_ModeTimingOverrideX2_Set`。
3. 生产 `add_mode()` 在**同一 ADL context** 重新枚举，要求请求唯一匹配；成功后 `driver_modes` 即标记 `windows_published=true`，创建分支没有单独验证 Windows 可切换。
4. 删除同样按精确 fingerprint。

生产 `delete_mode()` 也在同一 context 复查，不调用 `ADL2_Flush_Driver_Data`。跨 context 的持久化验证在 `amd_adl.rs` 的 `#[ignore]` 硬件测试里；普通单测和创建成功都不能替代该验证或实际 Windows 模式检查。

### AMD scaling

`amd_adlx.rs` 通过 ADLX 读取/写入：

- scaling mode：保持纵横比、整个面板、居中。
- GPU scaling。
- integer scaling。
- HDCP。

HDCP 写入成功后按驱动返回的 `restart_required` 决定是否提示重启。GPU scaling 写入失败会重读整组 AMD 状态；重读也失败则标为不可用。模式、integer scaling、HDCP 写入失败则回滚到 UI 缓存的上次值，并非已确认驱动值。ADL2 的 `atiadlxx.dll` 和 ADLX 的 `amdadlx64.dll` 均以 `LOAD_LIBRARY_SEARCH_SYSTEM32` 加载。

### 显示源映射

AMD 需要把 ADL adapter/display source 映射到当前主 GDI source。若当前主显示是虚拟显示适配器而 AMD 物理源不是主显示，GUI 刷新应明确报告“无法精确映射当前主显示源”，不是把另一个源当作主显示 fallback。

## 8. `driver_modes` 统一语义

驱动模式目录向 UI 提供统一的 `DriverModeCatalog`，但下层行为仍区分 NVIDIA、AMD 和 Windows 既有模式。

### 模式身份

不要混淆两层身份：

- **模式 ID**：`stable_mode_id()` 对序列化的 `ModeIdentity` 做 64 位 FNV-1a 哈希。NVIDIA 用 `CustomModeFingerprint`，AMD 用 `AmdModeIdentity`，Windows 既有模式用宽、高、色深和 `display_frequency`；前缀分别为 `nvidia-`、`amd-`、`existing-`。ID 不含 `DISPLAYn` 或物理路径，不是全局设备 ID。
- **registry 归属**：先比显卡厂商；双方都有非空 `monitor_device_path` 时只比物理路径，任一侧缺失才比 GDI 名，两种字符串比较均忽略大小写。创建或登记仍要求当前有物理路径，不能拿空路径匹配规则授权创建。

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

- 工程目标是限定 DLL 搜索位置并保留加载来源。`nvcpl.dll` 和 AMD 库已限制搜索范围，`nvapi64.dll` 的两个按名加载点尚未兑现同等保证；不要把目标写成所有 DLL 的现状。
- 仅加载需要的导出函数，检查返回状态。
- 厂商 ABI 错误不能被转换为空目录。
- 写入操作前验证目标显示身份和模式唯一性。
- 不修改 Display Adapter devnode 代替 Monitor devnode。
- 不写私有注册表键模拟驱动 UI；使用官方接口或明确失败。
- 所有外部操作都应在 journal/内存回滚边界内完成。
