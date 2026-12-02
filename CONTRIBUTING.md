# 贡献指南

感谢你愿意改进 ValStretch。本文说明如何报告问题、搭建开发环境，以及代码、文案、测试、提交信息和 Pull Request 需要遵守的规范。

本文只汇总贡献时最常用的规则。完整规则分布在以下文档中，发生冲突时按此优先级判断：源码、测试与 `build.rs` 中可执行的约束 → `AGENTS.md` → 技术文档与知识库 → 本文。

| 文档 | 内容 |
| --- | --- |
| [`AGENTS.md`](AGENTS.md) | 项目最高优先级规则与关键约束 |
| [开发与变更指南](docs/knowledge_base/10-development-guide.md) | 按模块列出的改动检查清单、测试策略和完成定义 |
| [构建、测试与发布](docs/knowledge_base/08-build-test-release.md) | 环境要求、命令、profile 与发布流程 |
| [开发者知识库](docs/knowledge_base/README.md) | 架构、模块、数据与排障 |
| [技术文档](docs/technical.md) | 实现细节总览 |

## 报告问题

1. 先查阅[故障排查](docs/knowledge_user/07-troubleshooting.md)和[常见问题](docs/knowledge_user/08-faq.md)。
2. 在「高级设置 → 运行日志」下方点击「导出诊断报告」。界面无法启动时，在 `valstretch.exe` 所在目录运行：

   ```powershell
   .\valstretch.exe --export-diagnostics "$env:TEMP\ValStretch-report.zip"
   ```

3. 按[反馈模板](docs/knowledge_user/07-troubleshooting.md#33-提交问题反馈时提供什么)填写版本、系统、显卡与驱动、显示器、区服与启动器、完整错误提示和逐步复现步骤。

诊断报告不会自动上传，但包含硬件标识和应用路径，公开附加前请先检查。任何时候都不要提供 Riot 账号、密码或验证码。只有一张截图或一句“不能用”，通常无法定位问题。

如果问题可能被用来损害用户系统（例如路径注入或提权），不要在公开 issue 中贴出利用细节。先开一个只描述影响范围的 issue，请维护者提供私下沟通方式。

## 功能建议与项目范围

ValStretch 只面向 Windows 10 / 11 x64 上的 VALORANT。以下方向不会被接受：

- 引入任何 GPU 渲染路径。Slint 只启用软件渲染器。
- 注入游戏进程、读写游戏内存，或以任何方式绕过反作弊。
- 云端服务、账号系统或遥测。

较大的改动（新模块、改变自动模式状态机或持久化格式）请先开 issue 讨论方案，再开始编码。

## 开发环境

| 环境 | 能做什么 |
| --- | --- |
| Windows 10 / 11 x64 + Rust stable（MSVC 工具链）+ Windows SDK | 完整构建、运行 GUI、全部测试 |
| Linux / WSL | 仅核心逻辑测试与 Windows 交叉类型检查 |

Windows 上在仓库根目录运行：

```powershell
cargo run                                   # debug 运行
cargo build --release --bin valstretch      # 日常优化构建 → target\release\valstretch.exe
```

不带 `--bin` 的 `cargo build` 还会构建只读诊断工具 `display-probe.exe`；只需要主程序时请显式加 `--bin valstretch`。

Linux / WSL 上直接构建 GUI 会因 `fontconfig` 失败，请只构建核心库。不要尝试用 `RUST_FONTCONFIG_DLOPEN=1` 绕过，它对当前 Slint 版本无效。

```bash
cargo test --no-default-features --lib
rustup target add x86_64-pc-windows-gnu
cargo check --target x86_64-pc-windows-gnu --no-default-features --lib
```

> [!WARNING]
> 开发版会真实修改显示器设备、桌面分辨率、显卡驱动中的分辨率和 Windows 设置。请在你能自行恢复的机器上测试；显示切换或恢复过程中不要强制结束进程；不要删除 `%APPDATA%\valstretch` 中的恢复记录来清除提示。

## 项目结构

| 路径 | 职责 |
| --- | --- |
| `src/lib.rs` 及其模块 | lib crate `vs`：配置、显示、Monitor 事务、驱动模式、设置、i18n 等与界面无关的逻辑，可跨平台测试 |
| `src/main.rs` 与 `src/app/` | bin crate `valstretch`：Slint 与逻辑之间的桥接、回调、托盘、Toast 和窗口系统集成 |
| `src/ui_contract_tests.rs` | lib crate 内的 UI 与桥接源码契约测试 |
| `ui/*.slint` | 界面的真相来源：`app-window.slint`、`components.slint`、`theme.slint` |
| `assets/i18n/*.toml` | 七种语言文案，由 `build.rs` 在编译期校验 |
| `build.rs` | 编译 Slint、校验翻译、嵌入图标 |
| `src/bin/display-probe.rs` | 只读显示身份诊断工具 |
| `examples/render-readme.rs` | 离屏渲染 README 中的界面截图 |
| `scripts/release.cmd`、`.github/workflows/release.yml` | 发布构建与打包 |
| `docs/` | 技术文档、开发者知识库、用户手册 |

## 编码规范

### 通用

- 新逻辑优先放进 lib crate 并配上测试；`src/main.rs` 与 `src/app/` 只做 UI 桥接和系统集成。
- Windows 专属代码用 `#[cfg(windows)]` 隔离，保证 `cargo test --no-default-features --lib` 在非 Windows 平台仍能编译运行。
- 使用 `cargo fmt --all` 格式化，`cargo clippy --all-targets -- -D warnings` 必须零警告。
- 标识符使用英文；注释、文档和用户可见文案默认使用简体中文，与现有代码保持一致。注释说明“为什么”和关键约束，不复述代码。
- 删除不再使用的代码，不保留注释掉的旧实现。
- 新增依赖要在 PR 中说明必要性。不要升级或放宽精确锁定的版本（如 `slint = "=1.19.1"`），除非 PR 本身就是为了升级并完成了验证。

### 错误处理

这是本项目最重要的规范：

- 失败必须以错误、日志或测试失败的形式如实暴露，不吞掉错误、不伪造成功。
- 多步恢复要尽力完成所有步骤，最后聚合报告错误，不能在第一项失败时提前返回。例如某台 Monitor 恢复失败时，仍要继续恢复其余设备并尝试恢复原始桌面分辨率。
- 面向用户的错误必须同时包含：准确的失败原因、相关对象（文件路径、区服、显示器、驱动）、必要的技术细节、下一步怎么处理，以及处理后如何重试。同一根因在预检、日志、Toast 等出口要使用一致的引导文案。用户无法自行恢复时，要说明限制和所需的外部条件，不给出虚假的解决步骤。

```text
✗ 操作失败：CR_ACCESS_DENIED

✓ 上次自动拉伸没有完整恢复：Windows 无法重新启用某个显示器（原因：访问被拒绝）。
  显示器和原来的桌面分辨率可能仍未恢复。请完全退出 VALORANT，确认所有显示器在
  Windows“设置 > 系统 > 显示”中可见，然后以管理员身份重启 ValStretch；
  恢复记录已保留，重试前不要删除。
```

### 显示、驱动与事务

- 改变 Monitor 或桌面状态之前，先写入 journal 并启动 watchdog。
- 新增设置字段时给它一个合理的默认值即可，不要递增 `schema_version`：旧文件缺失的字段自动取默认值，不认识的字段会被忽略。只有字段改名、改类型或改含义这类不兼容变化，才递增 `schema_version` 并编写迁移和测试。比当前程序更新的版本要明确报错，不得覆盖。无法可靠迁移的恢复记录要保留并报错引导，不得静默丢弃。
- NVIDIA advanced scaling（`0x66`）与 override（`0x67`）是两个独立状态；`nvcpl.dll` 只能经 `src/nvcpl.rs` 加载。
- 修改 FFI 结构体、调用约定、函数序号或接口 ID，需要有驱动版本依据和实机验证；新增 `unsafe` 块要用 `// SAFETY:` 注释写明成立的前提。

各模块的完整检查清单见[开发与变更指南](docs/knowledge_base/10-development-guide.md)第 3–9 节。

### UI（Slint）

- 界面改动在 `.slint` 文件中完成，Rust 侧只负责属性和回调桥接。
- 主窗口永久使用应用内无边框标题栏，不要加入原生标题栏或运行期切换窗口装饰。
- Tips 提示卡必须画在同一窗口的统一浮层中，不要换成原生 popup。新增或调整 Tips 时，要在 `src/ui_contract_tests.rs` 中补充 UI 契约测试。
- 检查七种语言、100%–150% DPI、深色与浅色主题下的文字都不重叠，关键操作不被截断。
- 修改主界面后，运行 `cargo run --locked --example render-readme` 重新生成 `docs/images/` 中的截图，检查后与改动一起提交。

### i18n

- 修改已有文案，或新增、删除、重命名 key 时，必须同步更新全部七个语言文件：`zh-CN`、`en`、`zh-TW`、`zh-HK`、`ja`、`ko`、`ru`。每种语言都要提供与中文语义一致的正式翻译，不能只改中文，也不能用中文、英文或 key 字符串临时占位。
- 七个文件的 key 集合必须完全一致，否则 `build.rs` 的 `verify_translations()` 会让构建失败；各语言的 `{0}` / `{1}` 占位符集合也必须与中文一致，由 `i18n::tests` 校验。
- 用 `i18n::t()` 取无参数文案，用 `i18n::tr()` 取带插值的文案。缺少 key 会直接 panic，不要捕获后返回中文或 key 字符串。

### 设置

- 新增设置字段时，同步修改 `Settings`、`Default`、`validate()`、UI 属性和 `src/app/settings_panel.rs::current_settings()`；如果新字段的默认值对老用户有特别含义，补一个旧文件缺失该字段时取默认值的测试。
- 跨字段约束写进 `validate()`，不要只靠在 UI 中禁用控件来保证。

## 测试

- 纯逻辑单元测试放在对应模块的 `#[cfg(test)]` 中。单个测试应在 60 秒内完成，不依赖真实 GPU、显示器或管理员权限。
- 修复 bug 时，先写一个能复现问题的失败测试。
- 需要真实硬件或驱动的测试标记为 `#[ignore = "原因"]`，并在原因中写明是否会改变驱动状态。这类测试需要手动运行：

  ```powershell
  cargo test --locked --lib <测试名> -- --ignored
  ```

  会改变外部状态的测试必须先记录原状态，并在失败路径上也尽力恢复。
- 锁定关键行为的契约测试（例如 `monitor_disable_auto` 中的恢复聚合测试、`config.rs` 的区服定位测试以及 `ui_contract_tests.rs` 中的界面契约）不能为了让改动通过而削弱。行为确实需要改变时，同时更新测试、`AGENTS.md` 和相关文档。

## 提交前检查

仓库目前只在发布时由 GitHub Actions 运行这些门禁，Pull Request 没有自动检查，请在本地运行：

```powershell
cargo fmt --all -- --check
cargo test --locked --no-default-features --lib
cargo test --locked --bin valstretch -- --test-threads=1
cargo clippy --locked --all-targets -- -D warnings
git diff --check
```

改动构建配置或发布流程时，再运行 `cargo build --locked --profile dist --bin valstretch`。CI 使用最新 stable 工具链，新版本 Clippy 引入的 lint 也会导致发布失败。

因缺少硬件或环境（例如没有 AMD 显卡、多显示器或国服客户端）而无法运行的验证，请在 PR 中逐项列出，不要写“全部通过”。

## 提交信息

使用 [Conventional Commits](https://www.conventionalcommits.org/zh-hans/v1.0.0/)：

```text
<type>(<scope>): <subject>
```

- **type**：`feat`、`fix`、`refactor`、`perf`、`test`、`docs`、`style`、`ci`、`chore`、`revert`。
- **scope**：受影响的模块或领域，例如 `monitor`、`config`、`driver_modes`、`display`、`scaling`、`settings`、`i18n`、`ui`、`diagnostics`、`release`。
- **subject**：英文、祈使语气、小写开头、结尾不加句号，与现有提交历史一致。
- **破坏性变更**：在冒号前加 `!`，并在正文中说明影响和升级方式，例如 `fix(monitor)!: preserve recovery identity and trace display changes`。
- 标题必须直接以 type 开头。禁止写成 `@fix(config): ...`，也禁止用单独的 `@` 行包裹提交信息。
- 一个提交只包含一组逻辑相关的改动；纯格式化单独提交为 `style: ...`。

```text
feat(monitor): add exact guide-mode verification
fix(config): preserve CN account snapshot selection
docs(knowledge-base): document driver mode lifecycle
```

## Pull Request

1. 从最新的 `main` 拉出分支，命名如 `fix/monitor-restore-order`、`feat/custom-refresh-rate`。
2. 保持 PR 小而聚焦，不要把无关的重构或格式化混进功能改动。
3. 不要修改 `Cargo.toml` 中的版本号（版本发布由维护者完成），也不要提交 `target/`、`dist/`、诊断报告、`settings.json` 等本机数据。
4. 按下表同步文档：

   | 变化 | 需要更新 |
   | --- | --- |
   | 用户可见的功能或用法 | `README.md` 与 `README_EN.md`，必要时更新 `docs/knowledge_user/` |
   | 实现、构建、发布细节 | `docs/technical.md` 与 `docs/knowledge_base/` 对应主题页 |
   | Monitor 自动模式合同 | `docs/knowledge_base/11-monitor-auto-contract.md` |
   | 性能优化行为或 UI 状态 | `docs/knowledge_base/12-performance-optimization.md`、`docs/knowledge_user/11-performance-optimization.md` |
   | 新的项目级约束 | `AGENTS.md` |

5. PR 描述请使用以下模板：

   ```markdown
   ## 改了什么，为什么

   ## 影响范围
   <!-- 涉及的模块或状态：游戏配置、桌面模式、Monitor 设备、驱动分辨率、快捷键、UI、设置 schema …… -->

   ## 验证
   - [ ] cargo fmt --all -- --check
   - [ ] cargo test --locked --no-default-features --lib
   - [ ] cargo test --locked --bin valstretch -- --test-threads=1
   - [ ] cargo clippy --locked --all-targets -- -D warnings
   - 实机环境：<!-- Windows 版本、显卡与驱动版本、显示器与刷新率、DPI、区服 -->

   ## 未验证项与风险

   ## 截图
   <!-- UI 改动请附改动前后截图，深色与浅色主题各一张 -->

   ## 文档与 i18n
   - [ ] 已同步相关文档
   - [ ] 改动的文案已同步更新全部七个语言文件
   ```

## 完成定义

一项改动满足以下条件才算完成：

- 行为符合各状态域的归属和事务边界，没有吞掉错误或伪造成功。
- 失败显式、可诊断，并给出可执行的下一步。
- 设置 schema、UI、i18n 与文档已同步。
- 测试覆盖与改动风险相称，格式、测试、Clippy 和 `git diff --check` 全部通过。
- 未能在 Windows 或实机上验证的项目已在 PR 中明确列出。
- 测试和失败路径中改变的外部状态都尽力恢复了。

更详细的说明见[开发与变更指南 · 完成定义](docs/knowledge_base/10-development-guide.md#17-完成定义)。

## 开源协议

本项目采用 [GNU General Public License v3.0 only (GPL-3.0-only)](LICENSE)。向本项目提交 Pull Request 或其他贡献，即表示你同意所提交的内容同样以 GPL-3.0-only 许可发布。
