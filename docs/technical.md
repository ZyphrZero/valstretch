# ValStretch 技术文档

本文档记录开发、构建、发布和实现细节。面向普通用户的说明请看项目根目录的 `README.md`。

## 项目定位

ValStretch 是一个 Windows 小工具，用于把 VALORANT 设置为真实拉伸分辨率，并在游戏启动 / 退出时自动切换桌面分辨率与游戏配置。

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
    ├── monitor_disable_auto.rs
    ├── monitor_disable_route.rs
    ├── monitor_device.rs
    ├── custom_resolution.rs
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
- `src/display_target.rs`：只读映射 Windows CCD 显示路径、Monitor PnP 设备与 NVIDIA display ID。
- `src/process.rs`：检测 VALORANT 进程，并根据进程路径判断区服。
- `src/monitor.rs`：自动模式监控线程，负责游戏启动 / 退出时的应用和恢复流程。
- `src/monitor_disable_auto.rs` / `src/monitor_disable_route.rs`：独立的禁用 Monitor 自动监控与持久化显示事务，不改写游戏 cfg/ini。
- `src/monitor_device.rs` / `src/custom_resolution.rs`：枚举并禁用设备管理器中全部 present Monitor devnode、按原状态逐个恢复，并通过公开 NVAPI 管理 custom display。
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

`1440x1080`、`1280x960`、`1280x1024` 等常见 4:3 分辨率通常已在显示器 / 驱动模式列表中。切换失败时，多数情况是目标分辨率不被当前显示器或驱动支持。

若仍有黑边，需要用户在显卡控制面板或显示器 OSD 中把缩放方式设为全屏。

高级设置中的 NVIDIA 缩放模式覆盖开关直接读取并写入 NVIDIA App 的对应设置。启动程序和进入高级设置页时会同步当前状态；游戏启动、游戏退出和 ValStretch 退出均不自动修改该开关。游戏退出时只恢复配置文件与桌面分辨率，避免为关闭覆盖额外提交一次显示模式。

## 设置文件

用户设置保存到：

```text
%APPDATA%\valstretch\settings.json
```

新增字段时，`Settings::load` 会补齐默认值并回写。

`resolution_route` 决定分辨率实现路线：`0` 为原有 cfg/ini + 已有桌面模式路线（默认），`1` 为实验性的禁用设备管理器中全部 present Monitor + NVIDIA custom display 路线。两条路线并列存在，不互相 fallback。新路线的未完成事务另存为：

```text
%APPDATA%\valstretch\monitor-disable-transaction.json
```

恢复完成前禁止开始下一次禁用 Monitor 事务。

## 注意事项

- 本工具针对 Windows。
- 发布包不要附带开发文档或内部说明。
- 默认不公开源码，不在 README 中暴露内部结构和实现细节。
- README 面向普通用户，技术细节统一放在 `docs/`。
