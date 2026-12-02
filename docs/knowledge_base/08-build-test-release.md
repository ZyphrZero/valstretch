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

`--no-default-features --lib` 覆盖 `config`、`process`、`monitor_disable_auto`、`monitor_disable_route`、`settings`、`i18n`、`driver_modes` 与 `ui_contract_tests` 等跨平台测试，不会启动 GUI。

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

[`build.rs`](../../build.rs) 的构建步骤：

1. 写入诊断用的构建身份（Git commit、工作树是否有改动、Cargo 目标）。
2. 解析七个语言 TOML，只允许字符串叶子值；`verify_translations()` 比较各语言与中文的 key 集合，然后生成按 key 排序的静态查找表。
3. 编译 `ui/app-window.slint`，并按下述条件调用 `embed_resource::compile` 处理 `icon.rc`。

**图标嵌入的规范与实现有差距。** 规范要求仅对 Windows MSVC **目标**嵌入 `assets/logo/valorant.ico`（资源 ID 1），GNU 目标应跳过。实际条件是构建脚本自身的 `cfg!(target_os = "windows") && cfg!(target_env = "msvc")`，判断的是编译并运行该脚本的**主机**，没有读取 Cargo 的 `TARGET` 来决定是否调用。Linux/WSL 主机交叉检查 GNU 会跳过；Windows MSVC 主机即使指定 GNU 目标也会进入该分支。交叉检查通过不能证明正式 exe 中已有图标。

构建失败的常见根因：

- 新增 i18n key 但没有同步七个文件。
- TOML 无法解析或叶子值不是字符串。
- Slint 语法或导入错误。
- Linux 默认 GUI 构建缺少 fontconfig。
- 交叉目标误启用 Windows-only 资源。

占位符编号或出现次数不同会使 **i18n 单测**失败，不会单独使普通构建失败；验证命令见 [UI 与 i18n](06-ui-and-i18n.md)。

## 5. 发布脚本

入口：[`scripts/release.cmd`](../../scripts/release.cmd)。

```cmd
scripts\release.cmd
scripts\release.cmd -SkipTests
scripts\release.cmd -Jobs 2
```

参数：

| 参数 | 作用 |
|---|---|
| `-SkipTests` | 跳过脚本内 `cargo test`；CI 只在已单独验证后使用 |
| `-Jobs N` | 同时传给测试和 dist 构建，`0`/省略使用 Cargo 默认并行度 |
| `-h`/`--help`/`/?` | 显示帮助 |

脚本流程：

1. 读取 `Cargo.toml` 版本。
2. `cargo fmt --all -- --check`，格式检查失败时在测试和构建前停止，并提示运行 `cargo fmt --all`。
3. 可选运行 `cargo test --locked --no-default-features --lib` 与 `cargo test --locked --bin valstretch -- --test-threads=1`（与 CI 门禁保持一致）。
4. `cargo build --locked --profile dist --bin valstretch`。
5. 检查 `target\dist\valstretch.exe` 存在；不存在立即失败，不使用旧 exe。
6. 复制到随机 staging 目录。
7. 创建 `dist\valstretch-<version>-windows-x64.zip`。
8. zip 只包含 `<package>\valstretch.exe`。
9. 用 `certutil` 生成 exe 和 zip SHA-256。
10. 写入 `dist\SHA256SUMS.txt`。
11. 清理本次 staging 子目录；若它仍存在则返回失败。公共 `.staging` 根目录仅尝试移除。

**发布规范要求检查 Cargo、tar 和 SHA-256 工具的退出码，失败不得发布。** 脚本检查三者是否存在，并直接检查 Cargo、tar 的退出码；但 `:compute_sha256` 从 `certutil` 管道取纯十六进制行，只检查结果非空，不直接检查 `certutil` 的退出码，也不检查是否恰有 64 个十六进制字符。脚本返回成功不等于两项摘要已经独立验证：发布前用 `Get-FileHash -Algorithm SHA256` 分别复算 ZIP 和从该 ZIP 解压的 exe，与清单各自对应的行核对；缺项或不符就停止发布。

## 6. GitHub Actions 发布

[`release.yml`](../../.github/workflows/release.yml) 在 Windows runner 上运行，有两个入口：

- 推送匹配 `v*` 的 tag 即触发；格式验证在作业内执行，不是触发条件。
- 手动 workflow dispatch，输入 tag/draft/prerelease。

门禁顺序：

1. checkout 全历史。
2. 安装 stable Rust。
3. `cargo fmt --all -- --check`。
4. 校验 tag 为 `vMAJOR.MINOR.PATCH`（允许 `-rc.1` 等预发布后缀）。手动发布若发现同名 tag，先检出该 tag；再要求 tag 等于检出代码的 `v` 加 `Cargo.toml` 版本，否则停止，不修改版本或补建 tag。
5. `cargo test --locked --no-default-features --lib`。
6. Windows GUI bridge 测试。
7. `cargo clippy --locked --all-targets -- -D warnings`。
8. `scripts\release.cmd -SkipTests -Jobs 2`（脚本会再次在构建前检查格式，避免绕过工作流直接调用时延迟暴露）。
9. 验证 ZIP 内唯一文件是 `<package>/valstretch.exe`，并复算 **ZIP** 的 SHA-256 与清单比对；CI 不单独复算包内 exe 的摘要。
10. 上传 artifact 并创建/更新 GitHub Release。

手动发布不要求事先打 tag：若版本匹配但 tag 不存在，创建 Release 时会以本次工作流的提交 SHA 为 `--target` 创建 tag；已有 tag 则使用 `--verify-tag`。带预发布后缀的 tag 或手动勾选 `prerelease` 都会将 Release 标为预发布。

## 7. 交叉检查限制

非 Windows 核心检查能验证：

- 配置解析、合规检查、修复与多文件内存回滚逻辑。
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

## 8. 发布前检查表

- [ ] Cargo 版本与 release tag 一致。
- [ ] `cargo fmt --all -- --check` 通过。
- [ ] 核心测试通过。
- [ ] Windows GUI/Clippy 通过。
- [ ] i18n key、placeholder 校验通过。
- [ ] 目标硬件实测 Monitor 恢复和显示模式恢复。
- [ ] 升级说明提醒用户：若有未恢复的旧版 Monitor 自动事务，先用生成记录的版本恢复，再升级；不要删除或改写 journal。见[排障手册](09-troubleshooting.md#12-出现遗留-monitor-journal)。
- [ ] `display-probe` 输出的主显示映射符合预期。
- [ ] zip 只有 `valstretch.exe`。
- [ ] exe 和 zip checksum 已生成并复核。
- [ ] dist 目录没有误带旧 staging、测试文件或源码。
- [ ] 发布说明注明 NVIDIA/AMD、虚拟显示器和权限限制。
