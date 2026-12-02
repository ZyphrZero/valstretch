# 项目全景

## 1. 项目定位

ValStretch 是一个纯本地 Windows 桌面工具，用来管理 VALORANT 真实拉伸分辨率所需的多个状态域：

- 游戏 `GameUserSettings.ini` 中的分辨率、窗口模式和 letterbox 状态。
- Windows 桌面显示模式。
- Monitor PnP 设备的启用/禁用状态。
- NVIDIA/AMD 驱动中的自定义显示模式。
- NVIDIA/AMD 的显示缩放配置。

“真实拉伸”不是一个单独开关，而是游戏渲染、Windows 输出和驱动缩放共同作用的结果：

```text
游戏渲染为 4:3 目标分辨率
        +
游戏不主动补黑边
        +
Windows 输出同一低分辨率模式
        +
显卡采用全屏缩放
        =
4:3 画面横向填满 16:9 显示器
```

项目不包含云端、账户系统或遥测。它通过本地文件、Win32 API 和显卡驱动接口完成工作。

除显示状态管理外，高级设置还提供纯计算的鼠标灵敏度换算：`16:9 -> 4:3` 使用屏幕距离口径的 `0.75` 系数，CS2 与 VALORANT 双向换算使用同 DPI、同 `cm/360` 口径。换算结果不会写入游戏配置。

## 2. 两条分辨率路线

`Settings.resolution_route` 决定实现路线：

| 值 | 路线 | 当前定位 | 是否修改 INI | 是否操作 Monitor |
|---:|---|---|---|---|
| `0` | 传统 cfg / 已有模式路线 | 保留的旧路线 | 应用前备份；自动随游戏退出或停止监控恢复，手动需显式恢复 | 否 |
| `1` | 禁用 Monitor + 驱动模式路线 | 默认路线 | 手动不修改；自动仅在允许修改 cfg 时按用户选择维护三个字段，不还原旧值 | 是 |

路线 1 又按首页视图区分：

- `mode = 0`：自动模式。检测游戏 PID，可选的配置修正依赖区服证据；区服未知不阻止 Monitor 禁用、引导模式、目标模式和显示恢复事务。
- `mode = 1`：手动模式。用户分别控制 Monitor、驱动模式和桌面模式恢复，三个状态域保持独立。

默认设置是 `resolution_route = 1`、`mode = 0`、`auto_mode = false`。自动模式不会在首次启动时自行开启。

## 3. 功能边界

### 传统路线

- 自动发现国服或国际服配置目录。
- 按区服定位实际生效的 `GameUserSettings.ini`。
- 创建 `.valbak` 原始备份并幂等改写目标字段。
- 切换桌面分辨率。
- 自动模式在游戏退出或监控停止时，用 `.valbak` 尽力恢复本局记录的 INI。个别文件失败仍处理其余文件，并始终尝试恢复原桌面宽高；恢复报错则保留记录并合并上报。备份缺失不算写回成功的证据，详见[旧路线 journal](05-data-and-configuration.md#11-journal-数据)。传统手动模式没有这个 watchdog，需在对应区服执行恢复。
- 通过 NVAPI 尝试将每个显示目标的 GPU 缩放设为全屏；核心调用失败明确报告，核心成功但 NVIDIA advanced scaling `0x66` 同步失败则单独显示警告，不伪装成整体失败。

### Monitor 手动路线

- 枚举并禁用所有 `present && started` 的 Monitor devnode。
- 通过 journal 和独立 watchdog 恢复 Monitor；手动面板逐台切换会更新对应设备的恢复目标，不等同于自动事务中的临时切换。
- 在 Monitor 启用时创建或登记所需模式，确认引导与最终目标都在列表中，再禁用并应用已有模式。禁用期间可能读不到新登记所需的物理路径。
- 第一次手动切换前保存完整桌面模式。切换失败会尝试回滚；成功后要显式点击「恢复原始分辨率」。驱动回读成功不保证屏幕有画面，没有黑屏倒计时还原。
- 为稳定模式 ID 绑定 Windows 全局快捷键。
- 不读取或修改 VALORANT INI。

### Monitor 自动路线

- 自动路线从路径、父进程、有效签名和活动连接反向 DNS 线索识别国服/国际服；自动页不提供区服选择。
- 「允许修改 cfg」默认开启：选中游戏 PID 后才尝试按用户选择写窗口模式和两个 letterbox 字段，默认无边框加填充；不创建 `.valbak`，修正失败只告警。关闭该选项则跳过本局配置处理，退出也不重写。
- 要求管理员权限和稳定目标模式；区服证据未知时跳过 cfg 协作，配置目录可以暂时不可用。
- 创建或复用 `1280x882` 引导模式。
- 每局把 Monitor 列表、完整桌面模式、目标显示器接口路径和实例 ID 写入 schema `2` 的自动 journal，之后才禁用设备。
- 开启自动模式时若发现遗留自动 journal，会先复用同一恢复入口；恢复成功后清理 journal 并继续开启，失败时保留 journal 并明确阻止。
- 等待游戏窗口就绪，禁用 Monitor，应用引导模式并确认游戏窗口采用，再应用目标模式。
- 游戏退出、用户停止或应用失败时，逆序核对并启用需恢复的 Monitor，然后按保存的物理身份找到当前 GDI 源并恢复完整桌面模式；无需模式登记表。
- 本局失败且已补偿时，在该 PID 退出前不重试；目标复检或恢复失败会停止监控，须处理原因后重新开启。

## 4. 目标平台与技术栈

| 层 | 技术 |
|---|---|
| 语言 | Rust 2021 edition |
| GUI | Slint 1.x |
| 窗口后端 | winit |
| 渲染器 | Slint software renderer，仅 CPU |
| Windows API | `windows` crate |
| 进程检测 | `sysinfo` |
| 配置序列化 | `serde`、`serde_json`、`toml` |
| 错误上下文 | `anyhow` |
| 日志 | `log`、`env_logger`、`%APPDATA%\valstretch\valstretch.log`、应用内镜像缓冲区 |
| 文件夹选择 | `rfd`，通过 helper 进程隔离 |
| 驱动接口 | NVAPI、NVIDIA 控制面板 API（`nvcpl.dll`，由 NVIDIA 控制面板或 NVIDIA App 提供）CT API、AMD ADL2/ADLX |

Windows 是唯一真实运行目标。`--no-default-features --lib` 可在非 Windows 环境编译和测试平台无关逻辑；GUI 并不承诺在 Linux 上运行。

## 5. 仓库布局

```text
valstretch-code/
├── Cargo.toml                 # crate、feature、依赖和构建 profile
├── build.rs                   # i18n key 校验、Slint 编译、MSVC 图标嵌入
├── src/
│   ├── lib.rs                 # vs 核心库及 UI 契约测试
│   ├── main.rs                # valstretch GUI 二进制和 Slint 桥接
│   ├── bin/display-probe.rs   # 只读显示身份诊断工具
│   ├── config.rs              # VALORANT 配置定位、改写和门禁
│   ├── display*.rs            # 桌面模式与显示身份
│   ├── monitor*.rs            # 三种监控/Monitor 事务实现
│   ├── driver_*.rs            # 驱动模式目录和快捷键
│   ├── custom_resolution.rs   # NVIDIA custom timing
│   ├── amd_*.rs               # AMD 模式与缩放接口
│   ├── scaling.rs             # NVIDIA/AMD 缩放统一入口
│   ├── performance.rs         # Windows 性能优化即时写入
│   ├── sensitivity.rs         # 纯函数灵敏度换算、输入清理和结果格式化
│   ├── settings.rs            # 严格设置 schema
│   ├── i18n.rs                # 运行时翻译查询
│   ├── runtime_log.rs         # 日志分发
│   └── tray_win.rs            # 原生 Win32 托盘
├── ui/
│   ├── app-window.slint       # 主窗口和 ToastWindow
│   ├── components.slint       # 共享组件和唯一 Tips overlay
│   └── theme.slint            # 主题常量
├── assets/
│   ├── i18n/                  # 七种语言 TOML
│   ├── fonts/                 # 嵌入字体
│   ├── logo/                  # ICO/SVG
│   ├── img/、pay/、svg/       # UI 资源
├── docs/                      # 技术文档、开发者知识库和用户知识库
├── scripts/release.cmd        # Windows 最终构建与打包
└── .github/workflows/release.yml
```

## 6. 两个 crate 与两个二进制 target

Cargo package 名是 `valstretch`，但 library crate 名是 `vs`：

```rust
// src/main.rs 等二进制中的导入方式
use vs::config;
```

主要 target：

| target | 来源 | feature | 用途 |
|---|---|---|---|
| library `vs` | `src/lib.rs` | 不要求 GUI | 核心逻辑与单元测试 |
| binary `valstretch` | `src/main.rs` | `gui` | 正式 GUI 主程序 |
| binary `display-probe` | `src/bin/display-probe.rs` | 无显式声明 | 只读显示映射诊断 |

`default-run = "valstretch"` 只影响裸 `cargo run`。未指定 `--bin` 的 `cargo build` 会自动构建 `src/bin/*.rs` 中适用的二进制；只需要正式程序时应显式指定 `--bin valstretch`。

## 7. 启动时的重要工作

GUI 主程序启动阶段大致承担以下职责：

1. 解析内部 helper 参数；watchdog 和文件夹选择 helper 走专用分支，不创建常规主窗口。
2. 建立单实例约束；第二个常规实例不会继续初始化完整应用。
3. 初始化日志，将项目日志同步到终端和 UI 缓冲区。
4. 在加载设置和创建主窗口前恢复未完成的旧 cfg/ini 自动事务；失败时保留 journal 并停止常规启动。
5. 按显式 `schema_version` 完整严格加载 `settings.json`；不迁移、不补字段，加载失败时由用户确认是否隔离原文件并创建全新默认文件。
6. 显式选择 winit 软件渲染后端，固定主窗口为无边框，并配置 toast 窗口不激活、不显示任务栏按钮。
7. 注册嵌入字体与 CJK 回落链。
8. 创建 Slint 主窗口，安装翻译回调并打开 `translations-ready` 屏障。
9. 将设置同步到 UI；设置由 `AppController` 持有。先严格解析遗留 Monitor 自动 journal，再检查手动 journal；需要管理员权限时走提权重启流程，恢复失败时保留记录。
10. 连接 UI 回调；运行中的 Monitor 句柄由 `AppRuntime` 持有。
11. 初始化原生托盘、全局快捷键、窗口图标、DPI 和通知能力；登录早期 Explorer 未就绪时托盘注册执行有限重试。
12. 根据设置恢复自动模式或最小化到托盘状态。

精确顺序以 [`src/main.rs`](../../src/main.rs) 为准，尤其不要把外部状态恢复移动到可能再次修改显示状态的初始化之后。

## 8. 核心产品不变量

### 状态不能互相猜测

- Monitor 是否启动来自 SetupAPI/Config Manager 状态，不从是否能枚举显示模式推断。
- Monitor 路线的桌面原模式来自完整 `DisplayModeSnapshot`；传统路线只记录桌面宽高。两者都不从“最大分辨率”猜测原模式。
- 自动目标来自稳定 `mode_id`，不按宽高选择第一项。
- 两条自动路线均使用进程区服证据；传统自动路线不能在未知区服下改 INI，Monitor 自动路线可以跳过 cfg 继续。手动选区服只用于传统手动操作，`monitor_auto_region` 已不是输入。
- NVIDIA override 来自独立驱动 setting，不从 advanced scaling method 推断。
- 性能页状态来自 Windows 当前查询结果 `active`；`selected` 只表示当前开关请求的目标值，不保存原始快照。

### 事务先持久化再改外部状态

传统自动、Monitor 手动设备和 Monitor 自动显示事务都在改变其负责的外部状态前写 journal 并启动 watchdog。不要把这个保证套用到传统手动操作、手动桌面模式或可选的 INI 修正；它们的恢复责任见[状态所有权](02-architecture.md#5-状态所有权)。

### 错误必须可行动

用户可恢复的错误应说明：

- 哪个对象失败，例如配置文件、目录、Monitor instance ID、GDI 设备名、驱动 DLL。
- 底层原因，例如访问拒绝、文件只读、模式不存在、驱动映射不唯一。
- 用户下一步，例如退出游戏、解除只读、重新启用 Monitor、修复 NVIDIA 驱动及其控制面板组件、重启应用。
- 处理后从哪个操作重试。

不可由用户自行恢复时，必须说明需要的硬件、驱动或外部条件，不能提供虚假的修复步骤。

## 9. 文档边界

- 普通用户使用方式：[根 README](../../README.md)。
- 单篇完整实现说明：[technical.md](../technical.md)。
- Monitor 自动路线现行合同：[11-monitor-auto-contract.md](11-monitor-auto-contract.md)。
- Windows 性能优化即时应用：[12-performance-optimization.md](12-performance-optimization.md)。
- 面向普通用户的完整指南：[用户知识库](../knowledge_user/README.md)。
