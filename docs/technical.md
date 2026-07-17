# ValStretch 技术文档

本文档记录开发、构建、发布和实现细节。面向普通用户的说明请看项目根目录的 `README.md`。禁用 Monitor 路线的实施阶段、完成标准和实机验证记录见 [`monitor-disable-route-plan.md`](monitor-disable-route-plan.md)。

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
    │   └── display-probe.rs
    ├── config.rs
    ├── display.rs
    ├── display_target.rs
    ├── process.rs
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
- `src/monitor.rs`：自动模式监控线程，负责游戏启动 / 退出时的应用和恢复流程。
- `src/monitor_disable_route.rs`：禁用全部 present 且 started 的 Monitor devnode，持久化原设备状态，并通过正常退出、`Drop` 与独立 watchdog 尽力恢复本次禁用的设备。
- `src/monitor_device.rs` / `src/custom_resolution.rs`：管理 Monitor devnode，并通过公开 NVAPI 管理 NVIDIA custom display。
- `src/amd_adl.rs`：通过官方 ADL2 timing override API 枚举、创建和删除 AMD 自定义模式。
- `src/driver_modes.rs`：统一 NVIDIA/AMD 主显示模式目录、批量创建回滚、精确删除和 ValStretch 所有权登记。
- `src/manual_display_state.rs`：保存首次手动切换前的完整桌面模式，并仅在用户显式操作时恢复。
- `src/runtime_log.rs`：保留 `env_logger` 终端输出，并把本项目日志同步到应用内运行日志。
- `src/scaling.rs`：尝试应用 GPU 全屏缩放设置，并读写 NVIDIA App 的缩放模式覆盖状态。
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

该路线把三类状态作为相互独立的操作域：

1. **Monitor 设备状态**：用户可在 APP 内显式“禁用监视器”或“开启监视器”。禁用时只记录并处理本次操作前处于 started 状态的 present Monitor，恢复时按逆序重新开启。
2. **驱动自定义模式**：用户可同时选择多个预设，或把多个自定义宽高加入待创建列表，再批量写入当前主显示对应的 NVIDIA/AMD 驱动。批量中任一项失败会逆序删除本批已创建项。
3. **桌面模式**：切换驱动模式前只在第一次保存完整原模式；后续切换不覆盖。Monitor 开启、APP 正常退出或崩溃恢复都不会自动改回桌面分辨率，只有用户点击“恢复原始分辨率”才恢复并清理快照。

正常退出、`Drop` 和 watchdog 都会尝试开启本次禁用的 Monitor。custom mode 长期保留，退出时不删除；删除只能由用户显式触发。删除 ValStretch 未登记所有权的外部模式前，UI 必须再次确认。

NVIDIA 使用公开 NVAPI custom display 接口。AMD 使用 ADL2：先调用 `ADL2_Display_ModeTimingOverrideX3_Get` 让驱动生成完整 timing，再把返回的 `ADLDisplayModeInfoX2` 原样交给 `ADL2_Display_ModeTimingOverrideX2_Set`。现代 AMD 驱动上的 Set/Delete 会立即持久化，而 `ADL2_Flush_Driver_Data` 在该 timing override 路径固定返回错误，因此实现不调用 flush；持久化结果通过销毁 context 后重新创建 context 并重新枚举来验证，不提供成功 fallback。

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

高级设置中的 NVIDIA 缩放模式覆盖开关直接读取并写入 NVIDIA App 的对应设置。启动程序和进入高级设置页时会同步当前状态；游戏启动、游戏退出和 ValStretch 退出均不自动修改该开关。游戏退出时只恢复配置文件与桌面分辨率，避免为关闭覆盖额外提交一次显示模式。

## 设置文件

用户设置保存到：

```text
%APPDATA%\valstretch\settings.json
```

新增字段时，`Settings::load` 会补齐默认值并回写。

`resolution_route` 决定分辨率实现路线：`0` 为原有 cfg/ini + 已有桌面模式路线（默认），`1` 为禁用设备管理器中全部 present Monitor + NVIDIA/AMD 驱动模式管理路线。两条路线并列存在，不互相 fallback；路线 1 加载设置时会强制修正为 `mode = 1`、`auto_mode = false`。

路线 1 使用三个互不替代的状态文件：

```text
%APPDATA%\valstretch\monitor-disable-transaction.json
%APPDATA%\valstretch\custom-mode-registry.json
%APPDATA%\valstretch\manual-display-state.json
```

`monitor-disable-transaction.json` 只保存 Monitor 原设备状态，恢复完成前禁止开始下一次禁用事务。`custom-mode-registry.json` 只登记 ValStretch 创建模式的精确身份，用于所有权判断。`manual-display-state.json` 只保存首次桌面模式切换前的完整快照；显式恢复成功后删除。

## 注意事项

- 本工具针对 Windows。
- 发布包不要附带开发文档或内部说明。
- 默认不公开源码，不在 README 中暴露内部结构和实现细节。
- README 面向普通用户，技术细节统一放在 `docs/`。
