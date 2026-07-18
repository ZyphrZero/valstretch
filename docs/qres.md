# Rust QRes 技术文档

本文档说明仓库内 Rust 版 QRes 的定位、构建方式、命令行接口、显示模式切换流程和验证方法。它是独立的命令行二进制，不是 ValStretch GUI 的启动参数。

## 定位与边界

Rust QRes 的 Cargo binary target 名为 `qres`，入口位于 [`src/bin/qres.rs`](../src/bin/qres.rs)，参数解析与模式选择逻辑位于 [`src/qres.rs`](../src/qres.rs)，Windows 显示 API 封装复用 [`src/display.rs`](../src/display.rs)。

它只处理当前 Windows 会话的主显示器：

- 读取主显示器当前宽度、高度、色深和整数刷新率。
- 枚举 Windows 显示驱动已经发布的全部主显示器模式。
- 精确切换到枚举结果中存在的模式。
- 默认动态应用；显式指定 `--persist` 时请求 Windows 持久化显示设置。

它不会创建自定义分辨率，不会调用 NVIDIA/AMD custom mode API，不会修改 NVIDIA 缩放设置，不会读写 VALORANT 配置，也不会自动恢复切换前的模式。需要创建驱动自定义模式或管理恢复快照时，应使用 ValStretch 的“禁用 Monitor”手动路线。

QRes 仅支持 Windows。非 Windows 实现会明确报错，不提供模拟切换或 fallback。

## 调用流程

```text
std::env::args_os()
  -> Unicode 参数转换
  -> qres::parse_args()
  -> display::get_primary_display_mode()
  -> display::enumerate_primary_display_modes()
  -> qres::resolve_mode()
  -> display::set_primary_display_mode()
       -> 查找精确 DEVMODEW
       -> ChangeDisplaySettingsExW(..., CDS_TEST, ...)
       -> ChangeDisplaySettingsExW(..., apply_flags, ...)
       -> 重新读取当前模式并逐字段验证
```

显示模式用四元组表示：

```text
(width, height, bits_per_pixel, display_frequency)
```

四个字段必须与驱动枚举结果完全一致。QRes 不会把接近的刷新率、相同宽高但不同色深，或驱动未发布的分辨率视为可用模式。

## 环境要求

- Windows 目标环境。
- Rust stable MSVC 工具链。
- Visual Studio Build Tools 的“使用 C++ 的桌面开发”组件及 Windows SDK。

推荐确认当前工具链：

```cmd
rustc -Vv
cargo -V
rustup show active-toolchain
```

典型工具链名称为：

```text
stable-x86_64-pc-windows-msvc
```

## 构建

QRes 不使用 Slint GUI。构建时应关闭默认的 `gui` feature，避免编译不需要的 GUI 运行时依赖。

### Debug 构建

```cmd
cargo build --no-default-features --bin qres
```

产物：

```text
target\debug\qres.exe
```

### 日常 Release 构建

```cmd
cargo build --release --no-default-features --bin qres
```

产物：

```text
target\release\qres.exe
```

### 最终 Dist 构建

需要使用项目最终分发优化配置时：

```cmd
cargo build --profile dist --no-default-features --bin qres
```

产物：

```text
target\dist\qres.exe
```

`scripts\release.cmd` 面向 `valstretch.exe` 的测试、打包和 VMProtect 流程，不负责发布 `qres.exe`。QRes 需要使用上述 Cargo 命令单独构建和分发。

## 通过 Cargo 运行

Cargo 后面的第一个 `--` 用于分隔 Cargo 参数与 QRes 参数：

```cmd
cargo run --no-default-features --bin qres -- --help
cargo run --no-default-features --bin qres -- --current
cargo run --no-default-features --bin qres -- --list
```

直接运行已经构建的 EXE 时不需要这个分隔符：

```cmd
target\release\qres.exe --current
```

## 命令行接口

### 帮助与版本

```cmd
qres.exe --help
qres.exe -h
qres.exe --version
```

不提供参数时也会显示帮助并返回成功。

### 查看当前模式

```cmd
qres.exe --current
```

示例输出：

```text
2560x1440 32bpp @240Hz
```

### 枚举可用模式

```cmd
qres.exe --list
```

模式按宽度、高度、色深和刷新率排序并去重。当前模式末尾带 `*`：

```text
1920x1080 32bpp @144Hz
2560x1440 32bpp @240Hz *
```

应先通过 `--list` 确认目标四元组真实存在，再执行切换。

### 动态切换分辨率

```cmd
qres.exe --width 1440 --height 1080
```

`--width` 和 `--height` 必须同时提供。只指定宽度或高度会报参数错误；程序不会猜测 `4:3` 或其他宽高比。

省略 `--bits` 和 `--refresh` 时，QRes 使用当前模式的色深和刷新率。因此上述命令在当前模式为 `2560x1440 32bpp @240Hz` 时，实际请求的是：

```text
1440x1080 32bpp @240Hz
```

该完整模式必须存在于 `--list` 输出中。

### 指定完整模式

```cmd
qres.exe --width 1440 --height 1080 --bits 32 --refresh 240
```

也可以只修改色深或刷新率，宽高沿用当前值：

```cmd
qres.exe --refresh 144
qres.exe --bits 32 --refresh 240
```

这些命令同样要求合成后的完整四元组存在于驱动模式列表中。

数值选项同时支持等号形式：

```cmd
qres.exe --width=1440 --height=1080 --bits=32 --refresh=240
```

### 持久化模式

默认切换使用 `CDS_TYPE(0)` 动态应用，不请求写入 Windows 显示设置：

```cmd
qres.exe --width 1440 --height 1080 --refresh 240
```

需要持久化时显式添加 `--persist`：

```cmd
qres.exe --width 1440 --height 1080 --refresh 240 --persist
```

此时正式应用调用使用 `CDS_UPDATEREGISTRY`。`--persist` 修改的是 Windows 显示设置，不是 `%APPDATA%\valstretch\settings.json`。

如果 Windows 返回 `DISP_CHANGE_RESTART`，目标模式已经写入显示设置，但当前会话没有立即切换。QRes 会明确报告“需要重启 Windows 后生效”并返回退出码 `1`；这不是无副作用的普通失败，重启前应根据需要重新选择原模式或更新持久化设置。

`--persist` 必须和至少一个模式字段一起使用，不能单独使用，也不能与 `--current`、`--list`、`--help` 或 `--version` 组合。

动态和持久化模式都不会自动恢复。QRes 进程退出不代表桌面模式会立即恢复；需要恢复时必须再次调用 QRes 切换到原模式，或使用 Windows/ValStretch 的显式恢复操作。

## 参数规则

| 参数 | 范围或约束 | 省略行为 |
| --- | --- | --- |
| `--width` | `1..=16000`，必须与 `--height` 同时提供 | 使用当前宽度 |
| `--height` | `1..=16000`，必须与 `--width` 同时提供 | 使用当前高度 |
| `--bits` | `1..=128` | 使用当前色深 |
| `--refresh` | `1..=1000` Hz | 使用当前整数刷新率 |
| `--persist` | 只能与模式字段组合 | 默认动态应用 |

以下情况会被拒绝：

- 未知参数。
- 重复参数。
- 参数缺值、负数、非十进制整数或超出范围。
- 只提供宽度或只提供高度。
- 同时请求多个动作，例如 `--current --list`。
- 将查看/帮助参数与模式切换字段组合。
- 合成后的完整模式不在驱动枚举结果中。
- 命令行包含无法转换为 Unicode 的参数。

旧版 QRes 的 `/X:1440 /Y:1080 /D` 语法不受支持。项目不提供兼容解析路径。

## 切换语义

`display::set_primary_display_mode()` 的切换步骤如下：

1. 从主显示器模式目录重新查找宽、高、色深和刷新率完全匹配的 `DEVMODEW`。
2. 使用 `CDS_TEST` 调用 `ChangeDisplaySettingsExW`，驱动拒绝时不执行正式应用。
3. 使用动态标志 `0` 或持久化标志 `CDS_UPDATEREGISTRY` 正式应用。
4. 分类正式调用结果：成功时继续验证；`CDS_UPDATEREGISTRY` 返回 `DISP_CHANGE_RESTART` 时明确报告“已写入但需要重启”；其他返回码视为失败。
5. 仅在立即应用成功后再次读取主显示器当前模式。
6. 逐字段比较实际模式与目标模式；任一字段不一致都返回错误。

如果目标已是当前模式且没有指定 `--persist`，QRes 不调用显示切换 API，输出：

```text
当前已经是 2560x1440 32bpp @240Hz
```

指定 `--persist` 时，即使目标等于当前模式也会执行正式调用，以请求持久化当前模式。

QRes 只使用 `PCWSTR::null()` 所代表的主显示器，不接受显示设备名参数，不批量修改其他显示器。

## 输出与退出码

| 退出码 | 含义 |
| --- | --- |
| `0` | 成功，包括帮助、版本、查看、枚举、切换成功和动态 no-op |
| `1` | 执行阶段未立即完成，例如 Windows API 调用失败、驱动没有精确模式、测试/应用失败、持久化写入后要求重启或回读不一致 |
| `2` | 命令行参数或 Unicode 参数转换失败 |

参数错误会同时输出帮助。执行错误通过 `anyhow` 上下文输出调用阶段，例如：

```text
错误: 应用主显示器模式失败: ...
```

显示切换过程中屏幕可能短暂闪烁或黑屏，这是 Windows 应用显示模式时的正常现象。应避免在无法恢复桌面的远程会话或关键展示环境中直接尝试未经 `--list` 确认的组合。

## 验证

### 核心单元测试

```cmd
cargo test --no-default-features --lib
```

`src/qres.rs` 的测试覆盖：

- 无参数显示帮助。
- 参数任意顺序和 `--name=value` 形式。
- 默认动态策略与显式持久化策略。
- 宽高成对要求。
- 重复参数和动作冲突。
- 数值格式与范围。
- 从当前模式补齐省略字段。
- 精确驱动模式匹配。
- 动态/持久化 Win32 flags 映射及 `DISP_CHANGE_RESTART` 分类。

### 二进制类型检查

```cmd
cargo check --no-default-features --bin qres
```

### 安全的冒烟测试

以下命令不会切换显示模式：

```cmd
target\debug\qres.exe --help
target\debug\qres.exe --version
target\debug\qres.exe --current
target\debug\qres.exe --list
```

测试真实切换前应记录当前 `--current` 输出，并确保该原模式仍存在于 `--list` 中，便于显式切回。

## 常见问题

### 为什么只给 `--width 1440` 会失败？

QRes 不推断宽高比。必须同时提供 `--width` 和 `--height`，避免把宽屏、超宽屏或自定义 timing 错误地按固定 `4:3` 处理。

### 为什么 `1440x1080` 仍提示没有精确模式？

模式匹配还包括色深和刷新率。省略字段会使用当前值，例如当前刷新率为 `240Hz` 时，QRes 查找的是 `1440x1080 32bpp @240Hz`。先用 `--list` 检查目标组合；QRes 不负责创建缺失模式。

### 为什么 `cargo run -- --current` 启动了 ValStretch 或编译了 GUI？

仓库的 `default-run` 是 `valstretch`，默认 feature 包含 `gui`。运行 QRes 时必须显式指定 target 并关闭默认 feature：

```cmd
cargo run --no-default-features --bin qres -- --current
```

### 动态模式会在 QRes 退出时恢复吗？

不会。动态表示正式调用不带 `CDS_UPDATEREGISTRY`，不表示进程持有自动恢复事务。QRes 退出后当前桌面仍可能保持在新模式，直到用户、Windows 或其他程序再次切换。

### QRes 会影响 ValStretch 设置或自动模式吗？

不会直接读写 ValStretch 设置或 VALORANT ini，但两者操作的是同一个 Windows 桌面显示状态。同时运行并切换模式可能互相覆盖最终桌面状态，应避免并发操作。
