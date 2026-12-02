# AGENTS.md

ValStretch 是 Windows 上的 VALORANT 真实拉伸分辨率工具（16:9 → 4:3）：在 NVIDIA / AMD 驱动中创建 4:3 模式，游戏启动时禁用显示器并切换分辨率、退出时恢复显示器与桌面分辨率。Rust + Slint 软件渲染，只面向 Windows 10 / 11 x64。

本文件是所有贡献者（人和 AI 代理）都必须遵守的项目规则和关键约束。实现细节写在 `docs/`，本文只给入口，不重复说明。

## 项目规则

1. **禁止 GPU 渲染路径。** Slint 只启用 `renderer-software` + `backend-winit`，不得引入任何 GPU renderer。
2. **持久化格式向后兼容，只有不兼容变化才升版本。** 设置、journal、registry 等文件都带 `schema_version`。
   - **新增字段不升版本**：给字段一个合理的默认值，旧文件缺失该字段时取默认值；`settings.json` 加载时忽略不认识的字段，删除字段也不需要迁移。
   - **不兼容变化才升版本**：字段改名、改类型或改含义时递增版本号，编写从上一版本升级的迁移步骤和测试。
   - 无法可靠推导、又会影响恢复安全的信息（例如显示器的物理身份）不得编造默认值，此时保留原文件并报错引导；
   - 遇到比当前程序更新的版本时明确报错、提示升级程序，不得覆盖原文件。
3. **先记录、后修改，恢复尽力完成。** 改变 Monitor 或桌面状态前，先写 journal 并启动 watchdog。恢复时一项失败也要继续处理其余项，最后合并上报所有错误；恢复失败时保留 journal，不得删除。
4. **用户错误必须可行动。** 面向用户的错误要包含准确原因、相关对象（文件路径、区服、显示器、驱动）和必要的技术细节，并说明下一步怎么做、处理后从哪里重试。引导必须与已确认的根因一致；同一根因在预检、执行、日志和 Toast 中使用一致的文案。用户无法自行恢复时，说明限制和需要的外部条件，不给虚假的解决步骤。失败必须如实报告，不得伪造成功。
5. **i18n 七语言同步。** 修改已有文案，或新增、删除、重命名 key 时，必须同步更新 `assets/i18n/` 下全部七个语言文件，并为每种语言提供与中文语义一致的正式翻译；不得只改中文，也不得用中文、英文或 key 字符串临时占位。
6. **测试锁定的行为不得削弱。** 行为确实需要改变时，同时修改测试、本文件和相关文档，并在 PR 中说明原因。
7. **提交信息使用 Conventional Commits。** 格式为 `type(scope): subject`，标题直接以 type 开头，不得加 `@` 前缀或用单独的 `@` 行包裹。完整格式见 [`CONTRIBUTING.md`](CONTRIBUTING.md#提交信息)。

## 构建与验证

仅 Windows 是目标平台，完整开发需要 Rust stable（MSVC 工具链）和 Windows SDK。

```powershell
cargo run                                          # debug 运行
cargo build --release --bin valstretch             # 日常优化构建 → target\release\valstretch.exe
cargo build --profile dist --bin valstretch        # 发布构建（fat LTO）→ target\dist\valstretch.exe
cargo run --locked --example render-readme         # 重新生成 README 界面截图
```

提交前检查，与发布 CI 的门禁一致：

```powershell
cargo fmt --all -- --check
cargo test --locked --no-default-features --lib    # 核心逻辑，跨平台，不依赖 GUI
cargo test --locked --bin valstretch -- --test-threads=1
cargo clippy --locked --all-targets -- -D warnings
git diff --check
```

- 不带 `--bin` 的 `cargo build` 还会构建只读诊断工具 `display-probe.exe`（`src/bin/display-probe.rs`）。它不是主程序的运行时依赖，也不会被打进发布包。
- Linux / WSL 上只能跑核心测试，以及 `cargo check --target x86_64-pc-windows-gnu --no-default-features --lib`。带 GUI 的构建会因 `fontconfig` 失败，`RUST_FONTCONFIG_DLOPEN=1` 对当前 Slint 无效。
- 需要真实硬件的测试标记为 `#[ignore = "原因"]`，由开发者手动在实机运行。无法验证的项目必须在交付时逐项列出，不能写“全部通过”。
- 发布由 `scripts\release.cmd` 和 `.github/workflows/release.yml` 完成，发布包只包含 `valstretch.exe`。版本号由维护者修改。

## 架构

- **lib crate `vs`**（`src/lib.rs`）：所有与界面无关的逻辑，可跨平台测试。Windows 专属代码用 `#[cfg(windows)]` 隔离，保证 `--no-default-features --lib` 在其他平台仍能编译。
- **bin crate `valstretch`**（`src/main.rs` + `src/app/`，需要默认 feature `gui`）：按 `startup`、`window`、`toast`、`tray`、`driver_panel`、`hotkeys`、`auto_bridge`、`settings_panel` 分层组织 Slint 桥接与系统集成。新逻辑优先放进 lib crate。
- **UI 真相来源是 `ui/*.slint`**，由 `build.rs` 编译；改界面就改这些文件。`src/ui_contract_tests.rs` 用源码契约锁定关键 UI 结构。
- **核心拉伸机制**：统一的禁用监视器 + 驱动自定义模式架构，提供自动与手动两种视图：
  - 自动模式由 `monitor_disable_auto/`（`cfg_sync`、`observation`、`source`、`transaction`）编排；
  - 手动设备与桌面切换由 `monitor_disable_route.rs`、`manual_display_state.rs`、`driver_modes/`（`types`、`store`、`catalog`、`provisioning`）和 `display_target.rs` 协同完成；
  - 游戏配置目录发现与自动模式配置协作由 `config.rs` 负责。
- **显卡集成**：NVIDIA 走 `nvapi.rs`、`nvcpl.rs`、`custom_resolution.rs` 和 `scaling.rs`；AMD 走 `amd_adl.rs` 和 `amd_adlx.rs`。
- **其他模块**：`performance.rs` 负责 Windows 性能优化（即时写入），`settings.rs` 负责设置，`i18n.rs` 负责多语言，`diagnostics/` 负责诊断报告。

## 关键约束

以下约束都有测试或实机问题作为依据，修改相关代码前必须先阅读对应文档。

### 依赖与 UI

- **Slint 精确锁定版本（当前 `=1.19.1`）。** 透明窗口 `take_snapshot()` 保留 alpha 是主题交叉淡化和无边框圆角的前提（`1.17.1` 起修复），不得降级到 `1.17.1` 以下，也不得用 `make_opaque()` 覆盖快照 alpha。`.slint` 按语言 edition `1.19` 编译。升级 Slint 时，同步修改 `slint`、`slint-build`、`i-slint-core`、`i-slint-backend-winit` 四个版本号、`unstable-fontique-*` feature 名及 `fontique_*` 模块路径，评估新的 edition 行为，并重新生成 README 截图核对渲染。`i-slint-backend-winit` / `winit` 是有意加的直接依赖，用来给 Toast 窗口设置 `with_active(false)` 和 `with_skip_taskbar(true)`，不要当作重复依赖删除。
- **界面过渡动画由设置 `ui_animations` 决定，不跟随 Windows「动画效果」。** Slint 1.19 起，winit 后端会在启动和窗口获得焦点时按该系统开关写入 `MotionPreference`，`Reduced` 会跳过所有 `animate`。`app/window.rs::apply_ui_animation_preference()` 在启动和切换开关时应用用户设置，`UiAnimationPreferenceHandler::about_to_wait` 在每轮事件处理后重新应用；不要改到窗口事件钩子里处理 `Focused(true)`，那会与激活窗口的点击竞争。升级 Slint 时确认这一机制仍然有效，由 `ui_animation_setting_overrides_the_system_reduced_motion_preference` 测试锁定。
- **主窗口永久无边框。** Slint 固定 `no-frame: true`，winit 固定 `with_decorations(false)`，不得加入原生标题栏或运行期切换窗口装饰。自绘的关闭按钮和系统 `CloseRequested` 都要走 `request_close()`。见 `docs/knowledge_base/06-ui-and-i18n.md` §10。
- **Tips 只用唯一的窗口级 `TipsOverlay`。** 不得换成原生 `PopupWindow`，也不得复制提示卡或用局部 `z` 修补。新增或调整 Tips 要传入正确的 popup 坐标和尺寸，并补充 UI 契约测试。见 §7。
- **Toast 窗口。** 窗口 HWND 就绪后，用 `GetDpiForWindow` 计算物理像素尺寸，并保持 `NOACTIVATE + TOOLWINDOW`、不带 `APPWINDOW`。
- **托盘。** 由 `src/tray_win.rs` 原生实现，不依赖 `tray-icon` crate；`NOTIFYICONDATAW.cbSize` 必须显式赋值。

### 游戏配置与区服

- **国服和国际服实际生效的 `GameUserSettings.ini` 位置不同，需按区服分别定位。**
  - 国服使用账户快照 `Config\<GUID>\WindowsClient\`，`<GUID>` 来自 `RiotLocalMachine.ini` 的 `LastKnownUser`；
  - 国际服使用顶层 `Config\WindowsClient\`；
  - 由 `config.rs` 的 `cn_*` / `intl_*` 测试锁定。
- **区服判定只认已知的安装布局**，包括 `Tencent Games\VALORANT\live`、WeGame 的 `rail_apps` 布局和带 `(2001715)` 应用 ID 的目录。未知布局必须明确报错，不得默认当作国服；不带 ID 的 `VALORANT\live` 必须位于 `Tencent Games` 或 `WeGameApps\rail_apps` 之下。
- **国服目录搜索**会跳过符号链接和 reparse point，深度限制为五层，有 2 秒性能预算，由 `config.rs` 测试锁定。
- **INI 改写**必须幂等，并保留 CRLF。

### 显示与事务

- **显示源归属不能只按 GDI 编号匹配。** 禁用再启用 Monitor 后，Windows 会重新分配 `\\.\DISPLAYn` 编号。
  - 驱动模式 registry 在双方都有物理设备路径时按路径匹配；任一侧为空（Monitor 禁用期间 Windows 会清空它）时才按 GDI 名匹配（`RegistryTarget::same_display_source`）；
  - 自动 journal 用接口路径加实例 ID 唯一定位原显示器。

### 显卡驱动

- **NVIDIA `0x66` 和 `0x67` 是两个独立设置。** advanced scaling `0x66` 对应缩放模式与缩放设备，override `0x67` 对应缩放模式覆盖；两者均只在高级设置中由用户直接读写，写入后必须 commit，失败时回滚 UI；拉伸与切换流程不修改缩放设置。
- **`nvcpl.dll` 只能经 `src/nvcpl.rs` 的 `NvCplLibrary::load_first_usable()` 加载。**
  - 按固定顺序探测：NVIDIA App → NVIDIA 控制面板 → 驱动注册表登记目录 → `System32`，使用受限的 `LoadLibraryExW`。
  - `nvcpl.dll` 不是 NVIDIA App 独有，缺失时不得一律归因为“未安装 NVIDIA App”。仅当所有候选都是“文件不存在 / `0x8007007E` / `0x80070485`”时才给出安装引导。
- **修改 FFI 结构体、调用约定、函数序号或接口 ID**，必须有驱动版本依据和实机验证。

### 设置与系统写入

- **`settings.json`。** 文件位于 `%APPDATA%\valstretch\settings.json`。`Settings` 使用 `#[serde(default)]`：缺失字段取 `Default`，未知字段忽略，值的合法性由 `validate()` 判断。文件损坏或值不合法时，由用户确认后把原文件隔离为 `.invalid-*` 副本，再创建新的默认文件。新增设置字段要同步修改 `Settings`、`Default`、`validate()`、UI 属性和 `app/settings_panel.rs::current_settings()`，不需要改 `SETTINGS_SCHEMA_VERSION`。
- **性能优化是即时写入。** 开关直接代表 Windows 中的目标状态，拨动后立即写入并回读确认。不保存或恢复原始值，不创建快照文件，不在启动或退出时自动应用；部分写入失败时不回滚已成功写入的项目。见 `docs/knowledge_base/12-performance-optimization.md`。
- **i18n。** `build.rs::verify_translations()` 在编译期校验七个语言文件的 key 集合完全一致；`i18n::tests` 校验各语言的占位符集合与中文一致。缺少 key 会直接 panic，不得捕获后返回中文或 key 字符串。

## 文档

| 需要了解 | 文档 |
| --- | --- |
| 贡献流程、编码规范、PR 模板 | [`CONTRIBUTING.md`](CONTRIBUTING.md) |
| 各模块的改动检查清单、测试策略、完成定义 | [`docs/knowledge_base/10-development-guide.md`](docs/knowledge_base/10-development-guide.md) |
| 架构、模块、数据、驱动、排障 | [`docs/knowledge_base/README.md`](docs/knowledge_base/README.md) |
| Monitor 自动模式的流程与事务合同 | [`docs/knowledge_base/11-monitor-auto-contract.md`](docs/knowledge_base/11-monitor-auto-contract.md) |
| UI、Toast、Tips、主题、i18n | [`docs/knowledge_base/06-ui-and-i18n.md`](docs/knowledge_base/06-ui-and-i18n.md) |
| 构建 profile、发布脚本与 CI | [`docs/knowledge_base/08-build-test-release.md`](docs/knowledge_base/08-build-test-release.md) |
| 实现细节总览 | [`docs/technical.md`](docs/technical.md) |
| 面向用户的说明 | [`README.md`](README.md)、[`docs/knowledge_user/`](docs/knowledge_user/README.md) |

改动用户可见的行为时，要同步更新 `README.md` / `README_EN.md` 和相应的用户文档；改动实现、构建或事务合同时，同步更新 `docs/` 中对应的主题页。
