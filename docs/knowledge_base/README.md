# ValStretch 项目知识库

> 核对基准：`0.5.7`（`8802910`）
>
> 最近核对：2026-12-02（对照源码、配置和测试；不代表已完成实机验收）
>
> 目标平台：Windows 10/11 x64；核心逻辑可在关闭 GUI feature 后跨平台测试

本目录把 ValStretch 的产品边界、架构、运行流程、模块职责、持久化数据、Windows/驱动集成、构建发布和排障方法拆成可检索的主题页。它面向维护者、测试人员和需要定位现场问题的开发者，不替代根目录面向普通用户的 `README.md`。

## 快速导航

| 文档 | 主要内容 | 适合何时阅读 |
|---|---|---|
| [01. 项目全景](01-project-overview.md) | 产品能力、自动与手动视图、目录、关键约束 | 第一次接触项目 |
| [02. 系统架构](02-architecture.md) | crate 分层、依赖方向、线程模型、错误与恢复边界 | 设计或评审改动前 |
| [03. 核心流程](03-core-workflows.md) | 手动/自动应用、Monitor 事务、配置修复、退出恢复 | 修改行为或排查状态机 |
| [04. 模块参考](04-module-reference.md) | 每个 Rust/Slint 模块的职责、入口 API、依赖与注意事项 | 定位实现文件 |
| [05. 数据与配置](05-data-and-configuration.md) | `settings.json`、INI、registry、journal、schema 与兼容规则 | 改设置、重置数据、恢复现场 |
| [06. UI 与 i18n](06-ui-and-i18n.md) | Slint 真相来源、Rust 桥接、软件渲染、Tips、Toast、多语言 | 改界面或文案 |
| [07. Windows 与驱动](07-windows-and-drivers.md) | 显示身份、GDI/CCD/Monitor、NVIDIA/AMD、精确模式语义 | 改系统或显卡集成 |
| [08. 构建、测试与发布](08-build-test-release.md) | 开发命令、profile、CI、打包与校验 | 验证或发布版本 |
| [09. 排障手册](09-troubleshooting.md) | 按症状定位根因、检查文件、恢复步骤 | 处理用户或实机问题 |
| [10. 开发与变更指南](10-development-guide.md) | 常见改动清单、测试策略、提交要求 | 开始编码和交付前 |
| [11. Monitor 自动模式合同](11-monitor-auto-contract.md) | 固定流程、区服绑定、配置协作、事务阶段、恢复顺序与实机验收 | 修改自动状态机或验收硬件流程 |
| [12. Windows 性能优化](12-performance-optimization.md) | 四项系统设置、即时写入、两层 UI 状态与失败重试 | 修改性能页或排查应用失败 |
| [13. 自动诊断与报告](13-diagnostics.md) | 事件关联、多屏/驱动基线、报告导出与证据限制 | 无法本地复现用户问题 |

## 按角色阅读

### 新维护者

建议依次阅读：

1. [项目全景](01-project-overview.md)
2. [系统架构](02-architecture.md)
3. [核心流程](03-core-workflows.md)
4. [模块参考](04-module-reference.md)
5. 根据任务选择 UI、驱动或构建章节

### UI / 文案维护者

先读 [UI 与 i18n](06-ui-and-i18n.md)，再读 [数据与配置](05-data-and-configuration.md) 中的设置 schema。UI 属性的默认值不能被当成持久化真相，最终设置对象由 `src/app/settings_panel.rs::current_settings()` 组装并交给 `src/settings.rs` 校验。

### Windows / 驱动维护者

先读 [Windows 与驱动](07-windows-and-drivers.md) 和 [核心流程](03-core-workflows.md) 中的事务顺序。显示器 devnode、Windows 显示源、驱动自定义模式和桌面模式快照是四个不同状态域，不能互相替代。

### 发布维护者

直接阅读 [构建、测试与发布](08-build-test-release.md)。日常 `release` profile 与最终 `dist` profile 的目标不同，发布包必须来自 `target/dist`。

## 真相来源优先级

知识库用于解释和导航，发生冲突时按以下顺序判断：

1. 源码、测试和 `build.rs` 中可执行的约束。
2. 仓库根目录 `AGENTS.md` 中的项目规则。
3. [技术文档](../technical.md) 与 Monitor 自动模式的[现行合同](11-monitor-auto-contract.md)。
4. 本知识库。

## 不可破坏的项目约束

- GUI 必须使用 Slint 软件渲染，禁止引入 GPU renderer。
- 失败必须如实报告，不吞掉错误、不伪造成功。
- 自动恢复使用 schema 2 journal 保存的物理接口路径和实例 ID，不靠模式登记表。升级前用生成旧记录的版本完成恢复；不要手工改写或删除未恢复记录。
- 面向用户的错误必须同时包含失败原因、相关对象和可执行的下一步处理方式。
- 国服与国际服的生效 `GameUserSettings.ini` 路径不同，不能统一扫描或互相回退。
- Monitor 自动事务和手动 Monitor 事务必须先写 journal、启动 watchdog，再改变外部状态。
- 自动恢复必须尽力完成所有组件，并聚合报告错误，不能因第一项失败提前停止。
- NVIDIA advanced scaling (`0x66`) 与 override (`0x67`) 是独立状态，两者均只在高级设置中由用户直接读写，拉伸与模式切换流程不修改缩放设置。
- 性能优化是即时写入模块，不保存或恢复原始设置，不创建性能快照；部分写入失败时保留已成功写入的状态，刷新后处理根因并重试。
- 修改或新增 i18n 文案时必须同步更新七个语言文件，并为每种语言提供正式翻译。
- Git 提交标题直接使用 Conventional Commit，不得添加 `@` 前缀或包裹行。

## 关键入口速查

| 目的 | 入口 |
|---|---|
| GUI 启动与编排 | [`src/main.rs`](../../src/main.rs)、[`src/app/`](../../src/app/) |
| 核心库模块导出 | [`src/lib.rs`](../../src/lib.rs) |
| UI 契约测试 | [`src/ui_contract_tests.rs`](../../src/ui_contract_tests.rs) |
| 主窗口定义 | [`ui/app-window.slint`](../../ui/app-window.slint) |
| 共享 UI 组件 | [`ui/components.slint`](../../ui/components.slint) |
| 配置查找与协作修复 | [`src/config.rs`](../../src/config.rs) |
| Monitor 自动事务 | [`src/monitor_disable_auto.rs`](../../src/monitor_disable_auto.rs)、[`src/monitor_disable_auto/`](../../src/monitor_disable_auto/) |
| Monitor 手动事务 | [`src/monitor_disable_route.rs`](../../src/monitor_disable_route.rs) |
| 统一驱动模式目录 | [`src/driver_modes.rs`](../../src/driver_modes.rs)、[`src/driver_modes/`](../../src/driver_modes/) |
| 灵敏度换算 | [`src/sensitivity.rs`](../../src/sensitivity.rs) |
| Windows 性能优化 | [`src/performance.rs`](../../src/performance.rs) |
| 设置 schema | [`src/settings.rs`](../../src/settings.rs) |
| 发布入口 | [`scripts/release.cmd`](../../scripts/release.cmd) |

## 维护知识库

发布前从 `Cargo.toml` 取版本号，用 `git diff <上次核对的提交> -- Cargo.toml Cargo.lock build.rs src ui assets scripts .github/workflows` 找出行为变化，并单独核对未跟踪的新文件。先改对应主题页和用户步骤，再更新两套首页的版本与核对日期；只改版本号不算完成核对。

设置字段以 `src/settings.rs` 对照[数据与配置](05-data-and-configuration.md)；自动事务的格式、升级和恢复以[Monitor 自动模式合同](11-monitor-auto-contract.md)集中说明。其他页优先链接到这两篇，避免重复维护字段表或恢复步骤。文档承诺与实现有差异时，应分别写出规范、实际行为和验证边界。

发生以下变化时，应同步更新对应主题页：

- 新增、删除模块或改变依赖方向。
- 改变自动模式状态机、journal 字段、恢复顺序或 watchdog 参数。
- 新增设置字段、持久化文件、注册表项或命令行内部参数。
- 改变性能优化项目、即时写入目标、复检顺序或 UI 状态分层。
- 改变 `GameUserSettings.ini` 的定位、检查或改写边界。
- 升级 Slint、Windows API、NVAPI/`nvcpl.dll` CT、ADL/ADLX 集成。
- 修改构建 profile、CI 门禁、发布产物或打包结构。

文档中的命令默认从仓库根目录执行。路径示例使用 Windows 反斜杠；Markdown 链接使用仓库相对路径。
