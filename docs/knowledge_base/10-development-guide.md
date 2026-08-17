# 开发与变更指南

## 1. 开始前

### 先确认任务属于哪个状态域

| 问题 | 主要状态域 |
|---|---|
| 游戏配置未生效 | VALORANT INI / 区服定位 |
| 桌面模式错误 | GDI mode / `DisplayModeSnapshot` |
| 显示器被禁用 | Monitor devnode / journal |
| 模式不存在 | NVIDIA/AMD custom catalog / Windows mode directory |
| 黑边 | 游戏 letterbox + Windows mode + GPU scaling |
| 快捷键 | 持久化绑定 + Win32 runtime registration |
| UI 显示异常 | Slint binding / software renderer / DPI |

不要跨状态域顺手修复。例如 Monitor 启用失败不应通过恢复桌面分辨率来掩盖，INI 不合规也不应通过强制目标模式绕过。

### 使用 CodeGraph

仓库根已有 `.codegraph`。理解调用链、符号影响和修改范围时先使用 CodeGraph：

```powershell
codegraph explore "set_auto_mode MonitorDisableAuto begin_cycle restore_external_state"
```

字面量、i18n key 和文档搜索使用 `rg`；已知配置/文档文件直接读取。索引未初始化时由用户决定是否执行 `codegraph init -i`。

### 检查工作树

```powershell
git status --short
```

保留用户已有改动。不要因为任务只涉及一个模块就恢复其他文件，也不要使用 `git reset --hard` 或未授权的 checkout 覆盖工作树。

## 2. 推荐开发循环

1. 明确行为合同和错误/恢复边界。
2. 用 CodeGraph 查调用链和影响面。
3. 读取目标模块、相关测试和现行文档。
4. 先修改可测试核心逻辑，再修改 UI 桥接。
5. 同步设置/i18n/持久化 schema。
6. 添加与风险相称的测试。
7. 运行格式、核心测试和相关 Windows 检查。
8. 检查 `git diff --check` 与最终 diff。
9. 更新技术文档/知识库中的现行合同。

## 3. 修改配置处理

### 传统路线字段

修改 `config::apply_stretched()` 时检查：

- 只修改目标 ShooterGame 节的精确键。
- 注释、相似键名和其他节不误命中。
- 缺失键插入位置稳定。
- `FullscreenMode` 仍遵守 `HDRDisplayOutputNits` 锚点规则。
- CRLF/LF 保留。
- 重复调用幂等。
- `.valbak` 只创建一次。
- 恢复测试覆盖存在/不存在备份。

### Monitor 自动配置协作

修改 `inspect_monitor_auto_config()` 或 repair API 时检查：

- 只尝试修正 `False/False/FullscreenMode=1`；检查或写入失败必须降为带路径的非阻断警告。
- 不修改分辨率、窗口位置、动态分辨率和 preferred/confirmed mode。
- ShooterGame 节缺失明确报告，不创建伪完整节；该报告不能阻断 Monitor/桌面事务。
- Engine 节只删除三个历史错误键。
- 国服账户快照和已存在顶层同步文件一起处理。
- 顶层文件不成为账户快照 fallback。
- 多文件写入失败有内存回滚和错误聚合。
- 游戏确认退出后再次尽力固化，停止状态不确定时不写；失败只能产生警告。

### 区服路径

修改 `process.rs` 或 `config.rs` 的区服支持时，至少测试：

- Tencent 官方布局。
- WeGame 固定应用 ID 布局，覆盖 `无畏契约(2001715)` 与 `VALORANT(2001715)` 两种目录名。
- Riot 国际服布局。
- 路径大小写和合法后缀。
- 未知发行方明确失败。
- 国服/国际服生效文件互不 fallback。
- 扫描跳过 symlink 和 reparse point，仍满足五层和性能预算。

## 4. 修改 Monitor 事务

任何会改变 Monitor 或桌面外部状态的改动，都要回答：

1. 改变前是否已有足够 journal？
2. Watchdog 是否已启动并确认 ready？
3. 每个 phase 是否在外部动作前/后正确持久化？
4. 用户停止、游戏退出和应用失败是否走同一恢复入口？
5. 一项恢复失败时是否继续其余恢复？
6. 恢复失败是否保留 journal？
7. 是否有测试锁定应用顺序和逆序恢复？
8. 错误是否告诉用户具体设备、外部条件和重试方法？

### 手动事务不变量

- 只处理操作前 `present && started` 的 Monitor。
- 不保存或恢复桌面模式。
- 当前活动 transaction ID 才能授权手动模式切换。
- 正常退出、`Drop` 和 watchdog 都恢复设备。

### 自动事务不变量

- 启动前预检管理员权限和冲突状态。
- 每个 PID 重新识别区服和复检配置。
- 所有 present Monitor 必须 started。
- 等游戏窗口 ready 后才禁用 Monitor。
- 引导模式和目标模式精确验证，无 fallback。
- 游戏退出或停止时完整恢复。
- 失败 PID 退出前不重试。
- Monitor 恢复失败仍尝试桌面恢复。

### Journal schema 变更

不能只修改 struct：

- 递增 schema version。
- 明确旧 journal 是可迁移还是应拒绝并指导人工恢复。
- 更新加载校验、原子保存和 watchdog。
- 添加损坏/未知版本/路径注入测试。
- 更新排障文档和发布说明。

禁止静默丢弃旧 journal。

## 5. 修改显示模式

### 模式身份

新增字段或供应商 backend 时，稳定 ID 必须继续区分：

- vendor。
- GDI display source。
- 宽高。
- 色深。
- 精确刷新率。
- Windows/厂商需要的后端身份。

同尺寸不同刷新率不能合并。刷新目录不能按宽高把失效自动目标重新绑定。

### 应用与恢复

- 应用前 `CDS_TEST`。
- 应用后回读验证。
- 恢复完整 snapshot，不只宽高。
- 当前 active 模式拒绝删除。
- `dmDisplayFixedOutput` 的驱动规范化豁免不能扩大到其他字段。

### 创建批次

- 先验证请求和重复项。
- 已有精确 Windows 模式只登记，不重复提交驱动。
- 新建项必须通过厂商和 Windows 双重验证。
- 失败时只逆序删除本批新建项。
- 外部模式删除要求用户确认。

## 6. 修改 NVIDIA 集成

- `nvapi64.dll` 与控制面板 API `nvcpl.dll` 的职责分开。
- `nvcpl.dll` 的定位/加载只走 `nvcpl.rs::NvCplLibrary::load()`：四个候选位置的固定顺序（NVIDIA App → NVIDIA 控制面板 → 注册表登记目录 → `System32`）、去重和 `LoadLibraryExW` flags 不变，业务模块不得另写硬编码路径。
- DLL 缺失、依赖缺失和其他加载错误分别报告：保留每个候选的路径与 Windows 错误，只有全部候选都是“不存在 / `0x8007007E` / `0x80070485`”才给安装引导，其他错误引导修复驱动与控制面板组件，不得声称未安装 NVIDIA App。
- 导出缺失按“组件版本过旧”报告，并带上实际加载来源与路径。
- Custom timing 使用 CT AUTO policy；拒绝时失败，不手算 fallback。
- 发布 cache 后同时验证 NVAPI catalog 和 Windows mode directory。
- 删除清理 timing 与 unsupported-resolution cache。
- advanced scaling `0x66` 和 override `0x67` 永远独立。
- 写入后 commit，失败回滚 UI。

FFI struct、calling convention、函数序号或 query interface ID 的改动必须有驱动版本依据和 Windows 实机验证，不能仅凭反编译猜测提交生产路径。

## 7. 修改 AMD 集成

- 先让 `ModeTimingOverrideX3_Get` 生成完整 timing。
- 将完整结构原样交给 X2 Set。
- 创建/删除后重建 context 并重新枚举验证。
- 不调用 `ADL2_Flush_Driver_Data` 作为成功条件或 fallback。
- ADLX 设置变更失败回滚 UI。
- HDCP 成功文案提示重启 Windows。
- 主显示映射不唯一/不属于 AMD 时明确失败。

## 8. 修改设置

使用 [数据与配置](05-data-and-configuration.md) 的十二项同步清单。额外注意：

- `#[serde(deny_unknown_fields)]` 与手工 `reject_unknown_fields()` 都要保持一致。
- 仅当整个 `settings.json` 不存在时使用 `Settings::default()`；文件存在时缺失字段、未知字段、旧 schema 和非法现有值都必须失败，不补字段、不迁移、不兼容改写。
- 跨字段约束写进 `validate()`，不要只在 UI 禁用控件。
- UI 写入失败时回滚，不能保存一个驱动未接受的值。
- 设置错误面向用户时走 `SettingsValidationError` 的 i18n key/args。

## 9. 修改性能优化

性能优化是即时系统写入，不使用 `Settings` 或 `settings.json` 保存其状态，也不创建原值快照。修改前先读 [Windows 性能优化子系统](12-performance-optimization.md)，并保持以下约束：

- 查询条件、应用值和复检条件必须一致。
- 每次只写入被拨动项目的目标值，其他项目保持当前系统状态。
- 开关关闭时写入明确的关闭目标，不把它解释为恢复原始状态。
- 写入或复检失败不回滚已经成功写入的项目，刷新确认实际状态，并给出处理后再次拨动开关的引导。
- `selected`、`active` 两层状态不合并；不得重新引入 `applied` 或快照状态。
- 查询、应用和失败状态刷新都在后台线程执行。

改动至少运行 `performance::tests` 和性能页 UI 契约，再执行完整核心测试。

## 10. 修改 UI

### 结构

- 在 `.slint` 修改控件树。
- Rust 只做桥接和系统集成。
- 固定格式控件定义稳定宽高、grid track 或 aspect ratio。
- 文本在所有语言和 DPI 下不重叠、不截断关键动作。
- 控件内标题尺度应与紧凑桌面工具匹配。

### Tips

- 使用现有 `Tips` 触发器和唯一 `TipsOverlay`。
- 传窗口级 popup 坐标和宽度。
- 重复行 hover 时确保 overlay state 指向当前行。
- 不加原生 popup，不复制卡片。

### 主题

- 保持单截图交叉淡化。
- Timer 只更新 progress。
- 不在每帧分配 image。
- 不依赖 software renderer 不支持的圆角 clip。

### Toast/窗口

- 主窗口永久使用 Slint 应用内无边框标题栏和 winit `with_decorations(false)`；不得重新加入原生标题栏模式或运行期装饰切换。只在设置图标等必要场景从 raw-window-handle 获取 HWND。
- Toast HWND 按固定标题等待创建完成。
- DPI 从 `GetDpiForWindow` 获取。
- 保持 NOACTIVATE、TOOLWINDOW、无 APPWINDOW。

## 11. 修改 i18n

### 已有 key 的中文文案

只改 `assets/i18n/zh-CN.toml`。

### 新增 key

七语言同步相同 key，并保证 placeholder 集合一致。调用端根据需要使用：

- `t()`：无参数。
- `tr()`：`{0}`/`{1}` 插值。
- `option_list()`：稳定选项数组。

不要捕获缺 key panic 后返回中文或 key 字符串。这会破坏编译/测试期发现错误的合同。

## 12. 编写用户错误

### 推荐分层

底层：

```text
恢复 Monitor ROOT\DISPLAY\... 失败: CM_Enable_DevNode 返回 CR_ACCESS_DENIED
```

状态机：

```text
继续恢复其余 Monitor，并尝试恢复桌面模式；最终聚合错误
```

用户出口：

```text
上次自动拉伸没有完整恢复：Windows 无法重新启用某个显示器（原因：访问被拒绝）。
显示器和原来的桌面分辨率可能仍未恢复。请完全退出 VALORANT，确认所有显示器在
Windows“设置 > 系统 > 显示”中可见，然后以管理员身份重启 ValStretch；
恢复记录已保留，重试前不要删除。
```

### 检查表

- 原因准确。
- 对象明确。
- 技术细节足够排障。
- 下一步与已确认根因一致。
- 说明从哪里重试。
- 不承诺无法保证的恢复结果。
- 同一根因在预检、日志、Toast 复用一致引导。

## 13. 测试策略

### 纯逻辑测试

优先覆盖：

- 文本解析、换行、幂等、精确节/键。
- 路径识别、未知布局和搜索边界。
- Settings 默认、完整 round-trip、缺失/未知/旧 schema/非法/交叉字段，以及失败不改写原文件。
- 模式身份、排序、registry 对账和快捷键规范化。
- 状态机阶段顺序、失败注入和恢复聚合。
- i18n key 与 placeholder。
- 灵敏度三种模式、`0.75` 宽高比系数、yaw 比例往返和三位小数格式化。
- 四个开关的即时写入、开关关闭目标、精确复检、失败不回滚和 UI 两层状态。
- UI 源码契约。

单个后端单测应在 60 秒内完成，避免依赖真实 GPU/Monitor。

### Windows 集成测试

覆盖：

- GDI 模式 test/apply/restore。
- Monitor disable/enable 和管理员错误。
- 手动/自动 watchdog 崩溃恢复。
- NVIDIA/AMD 模式创建、枚举、应用、删除。
- 全局快捷键注册冲突和 rollback。
- Toast DPI、焦点和任务栏，以及 Win10/Win11 永久无边框窗口的透明圆角、拖动和控制按钮。
- 性能优化的真实注册表、电源计划和写回失败重试。

测试应记录原始外部状态，并在 `finally` 等价路径尽力恢复。不要因为测试失败跳过恢复。

### 硬件矩阵

至少考虑：

- NVIDIA 单显示器和多显示器。
- AMD 物理主显示。
- 虚拟显示适配器作为主显示的明确拒绝。
- 60/120/144/165/240Hz 等多刷新率。
- 100/125/150% DPI。
- Tencent 官方、WeGame 中文/英文应用 ID 目录和 Riot 国际服布局。

## 14. 验证命令

窄改动至少运行相关测试和：

```powershell
cargo fmt --all -- --check
cargo test --no-default-features --lib
git diff --check
```

共享行为、Windows 桥接或发布改动再运行：

```powershell
cargo test --locked --bin valstretch -- --test-threads=1
cargo clippy --locked --all-targets -- -D warnings
cargo build --profile dist --bin valstretch
```

如果因平台或硬件无法运行某项，交付时明确列出未验证项和剩余风险，不能写“全部通过”。

## 15. 文档同步

| 变化 | 至少更新 |
|---|---|
| 用户可见功能/用法 | 根 `README.md` |
| 实现、构建、发布细节 | `docs/technical.md` |
| Monitor 自动合同 | `docs/knowledge_base/11-monitor-auto-contract.md` |
| 性能优化即时应用或 UI 状态 | `docs/knowledge_base/12-performance-optimization.md`、`docs/knowledge_user/11-performance-optimization.md` |
| 架构/数据/排障导航 | 本知识库对应章节 |
| 历史决策 | 新 ADR 或明确标记的分析文档，不覆盖现行合同 |

不要把当前行为只写在实施计划的“完成记录”中；日常维护者应能从技术文档或知识库直接找到。

## 16. 提交要求

提交标题直接使用 Conventional Commit：

```text
feat(monitor): add exact guide-mode verification
fix(config): preserve CN account snapshot selection
docs(knowledge-base): document driver mode lifecycle
```

禁止：

```text
@fix(config): ...
@
fix(config): ...
@
```

提交前检查 staged diff 只包含本次逻辑组。不要为了让提交“干净”而恢复用户未提交的其他修改。

## 17. 完成定义

一项改动完成应满足：

- 行为符合当前路线和状态域所有权。
- 失败显式、可诊断、可行动。
- 无静默 fallback 或伪成功。
- 持久化 schema、UI、i18n 和文档同步。
- 测试覆盖与风险相称。
- 格式、相关测试和 diff 检查通过。
- Windows/硬件未验证项被明确记录。
- 外部状态在测试和失败路径中得到尽力恢复。
