# 构建、测试与发布

## 1. 环境要求

### Windows 正式开发

- Rust stable。
- MSVC 工具链和 Windows SDK。
- Cargo、`tar.exe`、`certutil.exe` 可从 PATH 找到。
- 需要实机验证时安装 NVIDIA 显卡驱动（含控制面板组件，NVIDIA 控制面板或 NVIDIA App 均可提供 `nvcpl.dll`）或对应 AMD Software，并以管理员权限运行 Monitor 流程。

### Linux/WSL 逻辑开发

GUI 依赖 Slint/winit 和系统字体库。Linux 上直接构建默认 GUI 可能因 `fontconfig` 失败；推荐关闭默认 feature：

```bash
cargo test --no-default-features --lib
```

需要 Windows 类型检查时：

```bash
rustup target add x86_64-pc-windows-gnu
cargo check --target x86_64-pc-windows-gnu --no-default-features --lib
```

不要用 `RUST_FONTCONFIG_DLOPEN=1` 试图修复当前 Slint 版本，该变量对当前依赖无效。

## 2. 常用命令

### 格式和核心测试

```bash
cargo fmt --all -- --check
cargo test --no-default-features --lib
```

`--no-default-features --lib` 覆盖 config、process、monitor、settings、i18n、驱动模式纯逻辑等跨平台测试，不会启动 GUI。

### Windows GUI 测试

```powershell
cargo test --locked --bin valstretch -- --test-threads=1
```

GUI bridge、Toast 和 Windows-only 快捷键测试依赖 Windows；串行执行可减少窗口/托盘测试之间的干扰。

### 构建

```powershell
cargo build --release
cargo build --release --bin valstretch
cargo build --profile dist
cargo build --profile dist --bin valstretch
```

裸 `cargo build` 会同时构建适用的 `valstretch` 和 `display-probe`。只要正式主程序时显式 `--bin valstretch`。

### 静态检查

```powershell
cargo check --all-targets
cargo clippy --all-targets -- -D warnings
git diff --check
```

## 3. Cargo profile

| profile | LTO | codegen units | incremental | 用途 |
|---|---|---:|---|---|
| `release` | 关闭 | `8` | 开启 | 日常优化验证，编译较快 |
| `dist` | `fat` | `1` | 关闭 | 最终分发，体积/优化优先 |

两个 profile 都使用 `panic = "abort"`、去符号和非 debug 输出。发布脚本始终使用 `dist`。

编译内存或并行压力过高时：

```powershell
cargo build --profile dist --jobs 1
```

## 4. `build.rs` 门禁

构建脚本做三件事：

1. `verify_translations()`：校验七个语言 key 集合和字符串值类型。
2. 编译 `ui/app-window.slint`。
3. 只在 Windows MSVC 目标执行 `embed-resource::compile("icon.rc")`。

GNU 交叉 check 不执行 `.rc` 资源嵌入，以免找不到 `rc.exe` 破坏类型检查。MSVC 正式 exe 才会把 `assets/logo/valorant.ico` 作为资源 ID 1 嵌入。

构建失败的常见根因：

- 新增 i18n key 但没有同步七个文件。
- TOML key 对齐但占位符集合不一致。
- Slint 语法或导入错误。
- Linux 默认 GUI 构建缺少 fontconfig。
- 交叉目标误启用 Windows-only 资源。

## 5. 发布脚本

入口：[`scripts/release.cmd`](../../scripts/release.cmd)。

```cmd
scripts\release.cmd
scripts\release.cmd -SkipTests
scripts\release.cmd -Jobs 2
scripts\release.cmd -Pack -Jobs 2
```

参数：

| 参数 | 作用 |
|---|---|
| `-SkipTests` | 跳过脚本内 `cargo test`；CI 只在已单独验证后使用 |
| `-Jobs N` | 同时传给测试和 dist 构建，`0`/省略使用 Cargo 默认并行度 |
| `-Pack` | 从 `target\dist\valstretch.vmp.exe` 打包 VMProtect 保护后的 exe |
| `-h`/`--help`/`/?` | 显示帮助 |

脚本流程：

1. 读取 `Cargo.toml` 版本。
2. `cargo fmt --all -- --check`，格式检查失败时在测试和构建前停止，并提示运行 `cargo fmt --all`。
3. 可选运行完整 `cargo test`。
4. `cargo build --profile dist`。
5. 检查源 exe 存在；不存在立即失败，不使用旧 exe。
6. 复制到随机 staging 目录。
7. 创建 `dist\valstretch-<version>-windows-x64.zip`。
8. zip 只包含 `<package>\valstretch.exe`。
9. 用 `certutil` 生成 exe 和 zip SHA-256。
10. 写入 `dist\SHA256SUMS.txt`。
11. 清理 staging，任何清理失败也会使脚本返回失败。

脚本会检查 Cargo、tar 和 certutil 的存在及退出码。打包失败不能继续输出旧 ZIP 或旧 checksum。

## 6. GitHub Actions 发布

`.github/workflows/release.yml` 在 Windows runner 上触发：

- 推送 `vMAJOR.MINOR.PATCH` tag。
- 手动 workflow dispatch，输入 tag/draft/prerelease。

门禁顺序：

1. checkout 全历史。
2. 安装 stable Rust。
3. `cargo fmt --check`。
4. 校验 tag 格式并与 Cargo 版本一致。
5. `cargo test --locked --no-default-features --lib`。
6. Windows GUI bridge 测试。
7. `cargo clippy --locked --all-targets -- -D warnings`。
8. `scripts\release.cmd -SkipTests -Jobs 2`（脚本会再次在构建前检查格式，避免绕过工作流直接调用时延迟暴露）。
9. 验证 zip 只有一个 exe、checksum 与 zip 匹配。
10. 上传 artifact 并创建/更新 GitHub Release。

tag 版本不匹配时 workflow 应失败，不应在发布阶段修改 Cargo 版本或自动创建新 tag。

## 7. VMProtect 发布

`-Pack` 只在保护流程已将文件写入：

```text
target\dist\valstretch.vmp.exe
```

之后执行：

```cmd
scripts\release.cmd -Pack
```

保护 exe 不由 Cargo 生成，也不是普通调试流程的产物。发布记录应同时保留未保护 dist 构建和受保护包的 hash 证据。VMProtect 处理失败或文件缺失时，脚本应停止而不是打包上一次留下的 exe。

## 8. 交叉检查限制

非 Windows 核心检查能验证：

- 配置解析/改写/恢复逻辑。
- 区服路径判定。
- 纯逻辑状态机和稳定采样。
- 设置 schema、默认值、未知字段和 i18n。
- 无系统库依赖的驱动模式身份逻辑。

不能替代 Windows 实机验证：

- SetupAPI Monitor 启停。
- GDI `ChangeDisplaySettingsExW`。
- NVIDIA/AMD DLL ABI 和驱动模式。
- 托盘、WM_HOTKEY、DPI Toast，以及 Win10/Win11 永久无边框窗口的拖动、控制按钮、透明圆角和重绘。
- Windows 性能优化的真实注册表、电源计划和失败后刷新重试。
- 管理员权限和崩溃 watchdog。

## 9. 发布前检查表

- [ ] Cargo 版本与 release tag 一致。
- [ ] `cargo fmt --all -- --check` 通过。
- [ ] 核心测试通过。
- [ ] Windows GUI/Clippy 通过。
- [ ] i18n key、placeholder 校验通过。
- [ ] 目标硬件实测 Monitor 恢复和显示模式恢复。
- [ ] `display-probe` 输出的主显示映射符合预期。
- [ ] zip 只有 `valstretch.exe`。
- [ ] exe 和 zip checksum 已生成并复核。
- [ ] 如使用 VMProtect，确认 `target\dist\valstretch.vmp.exe` 是本次构建版本。
- [ ] dist 目录没有误带旧 staging、测试文件或源码。
- [ ] 发布说明注明 NVIDIA/AMD、虚拟显示器和权限限制。
