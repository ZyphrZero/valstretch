# ValStretch 技术文档

本文档记录开发、构建、发布和实现细节。面向普通用户的说明请看项目根目录的 `README.md`。Rust QRes 的独立构建、CLI 接口和显示模式语义见 [`qres.md`](qres.md)；禁用 Monitor 路线的实施阶段、完成标准和实机验证记录见 [`monitor-disable-route-plan.md`](monitor-disable-route-plan.md)。

## 项目定位

ValStretch 是一个 Windows 小工具，用于把 VALORANT 设置为真实拉伸分辨率。原有路线可在游戏启动 / 退出时自动切换桌面分辨率与游戏配置；禁用 Monitor 路线提供独立的手动设备与驱动模式管理台。

当前实现使用 Rust + Slint。核心逻辑和界面解耦，便于单独测试配置处理、进程检测、分辨率切换和设置持久化。

## 目录结构

```text
valstretch/
├── Cargo.toml
├── build.rs
├── assets/
│   ├── fonts/
│   ├── i18n/
│   ├── img/
│   ├── logo/
│   ├── pay/
│   └── svg/
├── docs/
│   ├── technical.md
│   ├── qres.md
│   ├── monitor-disable-route-plan.md
│   └── monitor-disable-route-analysis.md
├── scripts/
│   └── release.cmd
├── ui/
│   └── app-window.slint
└── src/
    ├── lib.rs
    ├── main.rs
    ├── bin/
    │   ├── display-probe.rs
    │   └── qres.rs
    ├── config.rs
    ├── display.rs
    ├── display_target.rs
    ├── process.rs
    ├── qres.rs
    ├── monitor.rs
    ├── monitor_disable_route.rs
    ├── monitor_device.rs
    ├── custom_resolution.rs
    ├── amd_adl.rs
    ├── driver_modes.rs
    ├── manual_display_state.rs
    ├── nvapi.rs
    ├── runtime_log.rs
    ├── scaling.rs
    ├── settings.rs
    ├── i18n.rs
    └── tray_win.rs
```

## 核心模块

- `src/config.rs`：查找、备份、恢复和改写 `GameUserSettings.ini`。
- `src/display.rs`：读取和切换桌面分辨率。
- `src/display_target.rs`：只读映射 Windows CCD 显示路径、Monitor PnP 设备、主显示 GDI 名称与 NVIDIA display ID。
- `src/process.rs`：检测 VALORANT 进程，并根据进程路径判断区服。
- `src/qres.rs` / `src/bin/qres.rs`：Rust QRes 的严格命令行解析、精确主显示模式选择和独立 CLI 入口。
- `src/monitor.rs`：自动模式监控线程，负责游戏启动 / 退出时的应用和恢复流程。
- `src/monitor_disable_route.rs`：禁用全部 present 且 started 的 Monitor devnode，持久化原设备状态，并通过正常退出、`Drop` 与独立 watchdog 尽力恢复本次禁用的设备。
- `src/monitor_device.rs` / `src/custom_resolution.rs`：管理 Monitor devnode，并通过 NVIDIA App CT API 保存/删除 custom timing、发布逻辑模式，再用 NVAPI 精确枚举驱动目录。
- `src/amd_adl.rs`：通过官方 ADL2 timing override API 枚举、创建和删除 AMD 自定义模式。
- `src/driver_modes.rs`：统一 NVIDIA/AMD 主显示模式目录、批量创建回滚、精确删除和 ValStretch 所有权登记。
- `src/driver_mode_hotkeys.rs`：校验并持久化驱动模式全局快捷键，以稳定模式 ID 关联快捷键和模式目录。
- `src/manual_display_state.rs`：保存首次手动切换前的完整桌面模式，并仅在用户显式操作时恢复。
- `src/runtime_log.rs`：保留 `env_logger` 终端输出，并把本项目日志同步到应用内运行日志。
- `src/scaling.rs`：尝试应用 GPU 全屏缩放设置，并读写 NVIDIA App 的缩放模式、缩放设备与覆盖状态。
- `src/settings.rs`：设置文件读写、默认值补齐和校验。
- `src/i18n.rs`：加载中英文文案资源。
- `src/main.rs`：Slint 界面绑定、事件处理、托盘、通知和设置持久化。
- `src/tray_win.rs`：Windows 托盘图标和右键菜单。

## 配置处理

工具会定位目标区服下的 `GameUserSettings.ini`，首次应用前会在原文件旁创建 `GameUserSettings.ini.valbak` 作为原始备份。

国服安装目录自动发现支持官方启动器布局 `Tencent Games\VALORANT\live` 和 WeGame 布局 `WeGameApps\rail_apps\无畏契约(2001715)\live`。两种布局都直接把 `live` 作为后续配置定位的根目录。

应用拉伸时会将相关分辨率、窗口位置、黑边、动态分辨率和全屏模式字段改为目标状态。处理过程保持幂等，并尽量保留原文件换行风格。

恢复时优先使用 `.valbak` 文件还原。没有备份的文件会跳过。

## 自动模式流程

自动模式启动后，后台线程按设置的监控频率检测 `VALORANT-Win64-Shipping.exe`。区服会从进程完整路径的官方布局或 WeGame 布局中显式判定，不对未知目录做默认推断。

```text
等待游戏启动
  -> 检测区服和配置路径
  -> 备份并改写配置文件
  -> 记录当前桌面分辨率
  -> 切换到目标分辨率
  -> 等待游戏退出
  -> 恢复配置文件
  -> 恢复桌面分辨率
```

关闭自动模式或退出程序时，如果当前处于已应用状态，会尝试执行清理恢复。

## 禁用 Monitor 手动路线

`resolution_route = 1` 只支持手动模式，不检测 VALORANT 进程，不扫描安装路径，也不读取或改写 `GameUserSettings.ini`。主界面不显示区服、配置目录或旧路线目标分辨率；自动标签保留但禁用。

该路线把四类状态作为相互独立的操作域：

1. **Monitor 设备状态**：用户可在 APP 内显式“禁用监视器”或“开启监视器”。禁用时只记录并处理本次操作前处于 started 状态的 present Monitor，恢复时按逆序重新开启。
2. **驱动自定义模式**：用户可同时选择 1440×1080、1280×960、1280×1024 三个预设，并可勾选一组自定义宽、高和整数刷新率，再批量写入当前主显示对应的 NVIDIA/AMD 驱动。预设沿用当前主显示器刷新率，自定义项使用输入的 `1..=1000Hz`；只有宽、高和刷新率都相同才视为重复，同一分辨率的不同刷新率可分别创建。批量中任一项失败会逆序删除本批已创建项。
3. **桌面模式**：切换驱动模式前只在第一次保存完整原模式；后续切换不覆盖。Monitor 开启、APP 正常退出或崩溃恢复都不会自动改回桌面分辨率，只有用户点击“恢复原始分辨率”才恢复并清理快照。
4. **全局快捷键**：每个已创建或登记的可应用模式最多绑定一个快捷键，绑定通过稳定模式 ID 跟随模式，不受拖动排序、刷新目录或重启影响。快捷键触发与列表“应用”按钮复用 `manual_display_state::switch_primary_mode(mode_id)`，只切换主显示器的分辨率、色深和刷新率并维护原模式快照，不改写 VALORANT ini，也不提交 NVIDIA 缩放设置。

`EnumDisplaySettingsW` 返回的 Windows/PC 模式只作为创建时的隐藏查重来源，不会在刷新时全量展示。用户在 ValStretch 中选择预设时，若 Windows 已有相同宽高、色深和刷新率的模式，则验证其精确 `DEVMODEW` 可应用并把这一项登记到驱动模式目录，不再向 NVAPI/ADL 重复提交 custom mode；未被用户选择的其他 PC 模式不进入目录。复用项应用时直接切换已验证的精确 Windows `DEVMODEW`，不进入只适用于 NVIDIA/AMD custom catalog 的发布流程；从 ValStretch 列表移除时只注销引用，不删除驱动中的实际模式。UI 将这些可操作项统一列在“可应用分辨率”下；默认按创建/登记顺序倒序排列，最新模式在顶部，用户拖拽后的顺序写入独立状态文件并跨刷新、重启保留，之后新增模式仍自动插到顶部。当前主显示器的宽高和刷新率与某项一致时，该项显示“使用中”标识，刷新率匹配允许 `0.05Hz` 的驱动上报误差。标记为“使用中”的项会同时禁用应用和删除按钮，删除 API 也会在刷新主显示器状态后拒绝删除或注销当前模式。

正常退出、`Drop` 和 watchdog 都会尝试开启本次禁用的 Monitor。custom mode 长期保留，退出时不删除；删除只能由用户显式触发。删除 ValStretch 未登记所有权的外部模式前，UI 必须再次确认。

全局快捷键支持逻辑主键 `A-Z`、主键盘 `0-9`、`F1-F24` 及常用 OEM 标点键（`` ` - = [ ] \ ; ' , . / ``），修饰键可使用 `Ctrl`、`Alt`、`Shift`、`Win`，也允许无修饰键。字母通过 winit 的 `key_without_modifiers()` 按当前键盘布局解析，数字、功能键与标点按主键盘物理位置识别；例如 `{`、`|`、`<`、`>`、`?` 分别规范化为 `Shift + [`、`Shift + \`、`Shift + ,`、`Shift + .`、`Shift + /`，与 Windows `RegisterHotKey` 的 VK 语义保持一致。托盘的 message-only 窗口统一附加 `MOD_NOREPEAT`，在 `WM_HOTKEY` 中按消息携带的修饰键与 VK 匹配当前稳定模式 ID，再发送回 Slint 主线程；因此已排队的旧注册 ID 不会在集合更新后误触发其他模式，主窗口最小化、隐藏到托盘或游戏位于前台时仍能处理。仅当 ValStretch 运行且 `resolution_route = 1` 时注册快捷键，切换到原有路线或退出时全部注销。打开录入弹窗会临时注销本应用的快捷键，取消后恢复原集合；保存采用原子更新，任一新组合注册失败时撤销新集合并恢复旧集合，只有 Windows 注册成功后才更新持久化状态。应用内重复组合或被系统/其他程序占用的组合不会覆盖旧绑定。

注册集合只包含当前主显示器模式目录中仍存在的绑定。模式暂时不在目录时保留磁盘绑定且不注册；它再次出现后自动恢复注册。成功删除或注销模式时同时移除绑定并注销对应快捷键。

NVIDIA 创建使用 NVIDIA App `nvcpl.dll` 的 CT 链路：`NvCplApiCTCalc` 按驱动 AUTO timing policy 计算逻辑/后端 timing；NVIDIA 官方 NVAPI 头文件明确说明其他 timing override 当前不支持持久化。AUTO policy 拒绝某个宽高/刷新率时立即报错，不能把显式公式计算成功误判为可保存。`NvCplApiCTTest(Set/Save)` 保存后，再依次调用 `NvCplApiAddUnsupportedResolutionToCache`、`NvCplApiFlushUnsupportedResolutionCacheToStorage` 和 `NvCplApiRefreshPersistedUnsupportedResolutionsCache` 发布 Windows/PC 模式。逻辑尺寸与后端扫描尺寸允许不同，例如 1980×1440 可对应 1984×1440 timing；cache 始终写逻辑尺寸。保存成功必须同时通过 NVAPI custom catalog 与 `EnumDisplaySettingsW`/`CDS_TEST` 验证；没有枚举到唯一新增项时不取得所有权，也不执行可能误删已有模式的清理。旧版本留下的、只在 custom catalog 中可见的模式会在应用前补发 cache。NVIDIA 删除同样使用 `NvCplApiCTDelete`，避免只删 NVAPI timing 后残留 unsupported-resolution cache。

AMD 使用 ADL2：先调用 `ADL2_Display_ModeTimingOverrideX3_Get` 让驱动生成完整 timing，再把返回的 `ADLDisplayModeInfoX2` 原样交给 `ADL2_Display_ModeTimingOverrideX2_Set`。现代 AMD 驱动上的 Set/Delete 会立即持久化，而 `ADL2_Flush_Driver_Data` 在该 timing override 路径固定返回错误，因此实现不调用 flush；持久化结果通过销毁 context 后重新创建 context 并重新枚举来验证，不提供成功 fallback。

## 构建

Windows MSVC 工具链：

```cmd
cargo build --release
```

日常 `release` 关闭 LTO、使用 8 个 codegen unit 并启用增量编译，用于快速验证优化构建。最终分发构建使用保留 fat LTO、单 codegen unit 并关闭增量编译的 `dist` profile：

```cmd
cargo build --profile dist
```

需要降低编译并行压力时，可为两种 profile 显式限制 Cargo 作业数：

```cmd
cargo build --release --jobs 1
cargo build --profile dist --jobs 1
```

普通 release 产物：

```text
target\release\valstretch.exe
```

最终分发产物：

```text
target\dist\valstretch.exe
```

仅测试核心逻辑：

```cmd
cargo test --no-default-features --lib
```

完整 Windows 目标类型检查：

```cmd
rustup target add x86_64-pc-windows-gnu
cargo check --target x86_64-pc-windows-gnu
```

## 发布脚本

发布脚本位于：

```text
scripts\release.cmd
```

普通发布包：

```cmd
scripts\release.cmd
```

脚本使用 `dist` profile。在需要降低构建并行压力的机器上，可显式限制 Cargo 作业数（`0` 或省略表示使用 Cargo 默认值）：

```cmd
scripts\release.cmd -Jobs 1
```

普通发布使用：

```text
target\dist\valstretch.exe
```

加壳发布包：

```cmd
scripts\release.cmd -Pack
```

加壳发布使用：

```text
target\dist\valstretch.vmp.exe
```

包内文件名始终为：

```text
valstretch.exe
```

发布包当前只包含可执行文件，不包含 README。

脚本会生成：

```text
dist\valstretch-<version>-windows-x64.zip
dist\SHA256SUMS.txt
```

`SHA256SUMS.txt` 包含包内 exe 和 zip 的 SHA256。

## VMProtect 发布注意事项

`-Pack` 不会调用 VMProtect，也不会调用 UPX。它只负责把已经生成好的 `target\dist\valstretch.vmp.exe` 复制进发布包，并在包内命名为 `valstretch.exe`。

建议流程：

```text
cargo build --profile dist
  -> VMProtect 生成 target\dist\valstretch.vmp.exe
  -> 测试 target\dist\valstretch.vmp.exe
  -> release.cmd -Pack
  -> 解压 dist zip 并测试包内 valstretch.exe
```

如果 VMProtect 已启用“压缩输出的文件”，不要再使用 UPX 二次压缩。

不建议保护 GUI 入口、Slint runtime、窗口回调、托盘回调、Win32 消息过程等框架和系统回调路径。优先保护小而稳定的核心判断或关键逻辑函数。

## 拉伸实现说明

真实拉伸依赖两部分：

1. 游戏配置进入目标 4:3 状态。
2. 桌面和 GPU / 显示器缩放进入全屏拉伸状态。

`1440x1080`、`1280x960`、`1280x1024` 等常见 4:3 分辨率可作为批量预创建项写入 NVIDIA/AMD 驱动。切换失败时会直接报告当前主显示映射或驱动拒绝原因，不会改走另一条路线。

若仍有黑边，需要用户在显卡控制面板或显示器 OSD 中把缩放方式设为全屏。

高级设置中的 NVIDIA 缩放模式、缩放设备和缩放模式覆盖直接读取并写入 NVIDIA App 的对应设置。模式使用 NVIDIA App 的原始枚举值（全屏幕 `1`、纵横比 `2`、无缩放 `3`、整数缩放 `4`），设备使用 GPU `1`、屏幕 `2`；UI 序号通过强类型映射转换，不能直接写入驱动。setting `0x66` 同时保存模式与设备，因此修改任一项都必须带上另一项整体提交。启动程序和进入高级设置页时会以驱动状态同步三项 UI；写入失败会回滚对应控件。

缩放模式覆盖 setting `0x67` 仍由用户独立控制，游戏启动、游戏退出和 ValStretch 退出均不自动修改。手动或自动应用拉伸时，现有流程仍会把 advanced scaling setting `0x66` 设置为“全屏幕 + GPU”；因此高级设置中选择的其他模式或设备会立即同步到 NVIDIA App，但下一次应用拉伸会重新同步为“全屏幕 + GPU”。游戏退出时只恢复配置文件与桌面分辨率，不额外提交 NVIDIA 设置。

## 设置文件

用户设置保存到：

```text
%APPDATA%\valstretch\settings.json
```

新增字段时，`Settings::load` 会补齐默认值并回写。

`resolution_route` 决定分辨率实现路线：`0` 为原有 cfg/ini + 已有桌面模式路线（默认），`1` 为禁用设备管理器中全部 present Monitor + NVIDIA/AMD 驱动模式管理路线。两条路线并列存在，不互相 fallback；路线 1 加载设置时会强制修正为 `mode = 1`、`auto_mode = false`。

路线 1 使用五个互不替代的状态文件：

```text
%APPDATA%\valstretch\monitor-disable-transaction.json
%APPDATA%\valstretch\custom-mode-registry.json
%APPDATA%\valstretch\driver-mode-order.json
%APPDATA%\valstretch\driver-mode-hotkeys.json
%APPDATA%\valstretch\manual-display-state.json
```

`monitor-disable-transaction.json` 只保存 Monitor 原设备状态，恢复完成前禁止开始下一次禁用事务。`custom-mode-registry.json` 登记 ValStretch 创建模式的精确身份，以及用户通过 ValStretch 添加并复用的 Windows/PC 已有模式引用；前者用于所有权和精确删除，后者只控制目录展示与精确模式切换。`driver-mode-order.json` 只保存当前列表的稳定模式 ID 顺序，不参与所有权判断；新模式不在已保存顺序中，因此在默认创建顺序内自动置顶。`driver-mode-hotkeys.json` 使用严格 schema v1 保存稳定模式 ID 与规范化按键组合，拒绝未知字段、未知 schema、空或重复模式 ID 以及重复快捷键。对 Windows/PC 已有模式点击“从列表移除”只注销这条引用，不会删除 NVIDIA App 或 Windows 中的实际模式，同时会清除该模式的快捷键。`manual-display-state.json` 只保存首次桌面模式切换前的完整快照；显式恢复成功后删除。

## 注意事项

- 本工具针对 Windows。
- 发布包不要附带开发文档或内部说明。
- 默认不公开源码，不在 README 中暴露内部结构和实现细节。
- README 面向普通用户，技术细节统一放在 `docs/`。
