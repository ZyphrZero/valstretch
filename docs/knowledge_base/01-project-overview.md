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

## 2. 运行视图

ValStretch 统一采用“禁用 Monitor + NVIDIA/AMD 驱动自定义模式”机制，按首页视图 `Settings.mode` 区分两种操作方式：

- `mode = 0`（默认）：**自动模式**。监听本地 VALORANT PID 并基于多源证据自动识别区服，完成 Monitor 禁用、1280×882 引导模式、目标 4:3 模式切换与退出恢复事务；可选开启「允许修改 cfg」维护游戏窗口模式与黑边字段，区服未知或目录缺失不阻塞显示事务。
- `mode = 1`：**手动模式**。用户分别控制 Monitor 启停、驱动模式创建/排序/应用、全局快捷键与手动桌面模式恢复，四个状态域相互独立。

默认设置是 `mode = 0`、`auto_mode = false`。自动模式不会在首次启动时自行开启。

## 3. 功能边界

### 手动视图

- 枚举并禁用所有 `present && started` 的 Monitor devnode。
- 通过 journal 和独立 watchdog 恢复 Monitor；手动面板逐台切换会更新对应设备的恢复目标，不等同于自动事务中的临时切换。
- 在 Monitor 启用时创建或登记所需模式，确认引导与最终目标都在列表中，再禁用并应用已有模式。禁用期间可能读不到新登记所需的物理路径。
- 第一次手动切换前保存完整桌面模式。切换失败会尝试回滚；成功后要显式点击「恢复原始分辨率」。驱动回读成功不保证屏幕有画面，没有黑屏倒计时还原。
- 为稳定模式 ID 绑定 Windows 全局快捷键。
- 不读取或修改 VALORANT INI。

### 自动视图

- 自动模式从路径、父进程、有效签名和活动连接反向 DNS 线索识别国服/国际服；自动页不提供区服选择。
- 「允许修改 cfg」默认开启：选中游戏 PID 后才尝试按用户选择写窗口模式和两个 letterbox 字段（「全屏」与「全屏窗口（无边框）」搭配「填充」均支持拉伸，默认无边框加填充）；修复时同步清除 `[/Script/Engine.GameUserSettings]` 中的三个历史冲突键，不创建独立备份文件，修正失败只告警。关闭该选项则跳过本局配置处理，退出也不重写。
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
│   ├── lib.rs                 # vs 核心库入口
│   ├── ui_contract_tests.rs   # UI 与桥接源码契约测试
│   ├── main.rs                # valstretch GUI 二进制入口
│   ├── app/                   # GUI 应用编排（startup/window/toast/tray/panel/hotkeys/auto/settings）
│   ├── bin/display-probe.rs   # 只读显示身份诊断工具
│   ├── config.rs              # VALORANT 配置发现、生效 INI 定位与自动模式配置协作
│   ├── display*.rs            # 桌面模式与显示身份
│   ├── monitor_disable_auto/  # 自动模式状态机、cfg 协作、观测、物理身份与事务
│   ├── monitor_disable_route.rs / monitor_device.rs  # 手动 Monitor 事务与 PnP 设备控制
│   ├── driver_modes/          # 统一驱动模式目录（types/store/catalog/provisioning）
│   ├── driver_mode_hotkeys.rs # 全局快捷键校验与持久化
│   ├── custom_resolution.rs   # NVIDIA custom timing
│   ├── amd_*.rs               # AMD 模式与缩放接口
│   ├── scaling.rs             # NVIDIA/AMD 缩放统一入口
│   ├── performance.rs         # Windows 性能优化即时写入
│   ├── sensitivity.rs         # 纯函数灵敏度换算、输入清理和结果格式化
│   ├── settings.rs            # 设置 schema 与容错加载
│   ├── i18n.rs                # 运行时翻译查询
│   ├── runtime_log.rs         # 日志分发
│   ├── diagnostics/           # 结构化诊断采集与报告导出
│   └── tray_win.rs            # 原生 Win32 托盘与热键窗口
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

1. 解析内部 helper 参数；watchdog、诊断导出和文件夹选择 helper 走专用分支，不创建常规主窗口。
2. 建立单实例约束；第二个常规实例唤醒已有实例后退出。
3. 初始化日志与启动诊断基线，将项目日志同步到终端、轮转文件和 UI 缓冲区。
4. 加载 `settings.json`：缺失字段取默认值、未知字段忽略，旧版 `resolution_route: 0` 自动置 `auto_mode = false`、旧单槽 `config_root` 迁入当前空区服槽，比当前更新的 `schema_version` 拒绝；加载失败时由用户确认是否隔离原文件并创建全新默认文件。
5. 显式选择 winit 软件渲染后端，固定主窗口为无边框，并配置 toast 窗口不激活、不显示任务栏按钮。
6. 注册嵌入字体与 CJK 回落链。
7. 创建 Slint 主窗口和 Toast 窗口，安装翻译回调并打开 `translations-ready` 屏障。
8. 将设置与当前显卡缩放状态同步到 UI；先严格解析遗留 Monitor 自动 journal，再检查手动 journal；需要管理员权限时走提权重启流程，恢复失败时保留记录。
9. 绑定各面板与窗口回调；运行中的 Monitor 句柄由 `AppRuntime` 统一持有。
10. 初始化原生托盘、全局快捷键、窗口图标、边缘缩放子类、DPI 和通知能力；登录早期 Explorer 未就绪时托盘注册执行有限重试。
11. 根据设置恢复自动模式或最小化到托盘状态。

精确顺序以 [`src/app/mod.rs`](../../src/app/mod.rs) 为准，尤其不要把外部状态恢复移动到可能再次修改显示状态的初始化之后。

## 8. 核心产品不变量

### 状态不能互相猜测

- Monitor 是否启动来自 SetupAPI/Config Manager 状态，不从是否能枚举显示模式推断。
- 桌面原模式来自完整 `DisplayModeSnapshot`，不从“最大分辨率”猜测原模式。
- 自动目标来自稳定 `mode_id`，不按宽高选择第一项。
- 自动模式基于运行进程的区服证据定位配置；证据未知或冲突时跳过 cfg 协作并发出警告，不按设置目录猜测区服。
- NVIDIA override 来自独立驱动 setting，不从 advanced scaling method 推断。
- 性能页状态来自 Windows 当前查询结果 `active`；`selected` 只表示当前开关请求的目标值，不保存原始快照。

### 事务先持久化再改外部状态

Monitor 手动设备和 Monitor 自动显示事务都在改变其负责的外部状态前写 journal 并启动 watchdog。不要把这个保证套用到手动桌面模式或可选的 INI 修正；它们的恢复责任见[状态所有权](02-architecture.md#5-状态所有权)。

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
- Monitor 自动模式现行合同：[11-monitor-auto-contract.md](11-monitor-auto-contract.md)。
- Windows 性能优化即时应用：[12-performance-optimization.md](12-performance-optimization.md)。
- 面向普通用户的完整指南：[用户知识库](../knowledge_user/README.md)。
