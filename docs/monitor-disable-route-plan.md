# 禁用 Monitor 路线实施计划与执行记录

> 状态：已完成
> 对应功能提交：`81f4c35 feat(display): add manual monitor and driver mode management`
> 实施分支：`feature/monitor-disable-route`
>
> 后续变更：路线 1 已重新显示并刷新国服/国际服 VALORANT 安装或配置目录，为未来自动模式准备路径；下文“不显示/不扫描配置目录”仅记录该提交完成时的历史边界，不再代表现行 UI。

本文档记录禁用 Monitor 路线从需求收敛、实现到实机验证的执行计划，并与执行该任务的 Agent 计划保持一致。现行实现细节以 [`technical.md`](technical.md) 和源码为准；早期 NVIDIA-only 可行性判断保留在 [`monitor-disable-route-analysis.md`](monitor-disable-route-analysis.md)，不再作为当前行为规范。

## 目标与不可变约束

- 路线 1 只支持手动模式，自动标签保留但禁用。
- 路线 1 不扫描、验证或显示 VALORANT 安装路径，不显示配置目录和国服/国际服。
- Monitor 设备状态、驱动自定义模式、桌面分辨率是三个独立状态域，任何一个操作都不能隐式改变另外两个状态域。
- APP 内提供显式的“禁用监视器”和“开启监视器”，正常退出或主进程异常终止后恢复本次禁用的 Monitor。
- Monitor 恢复不自动恢复桌面分辨率；桌面模式只能由用户显式恢复。
- custom mode 长期保留，只能由用户显式删除；不得在退出或恢复 Monitor 时自动清理。
- NVIDIA 使用公开 NVAPI custom display 接口，AMD 使用 ADL2 timing override 接口。
- 禁止 GPU 渲染路径、兼容 fallback、静默成功和模拟成功。

## 执行计划

下表与本任务最终的 Agent 执行计划逐项一致。

| 阶段 | 计划项 | 状态 |
|---|---|---|
| 1 | 固定路线 1 的手动边界、UI 隐藏规则与三个独立状态域 | 已完成 |
| 2 | 实现 Monitor 手动禁用、显式开启及正常退出/崩溃恢复 | 已完成 |
| 3 | 实现 NVIDIA/AMD 自定义模式管理与独立桌面模式恢复 | 已完成 |
| 4 | 接入设置和 UI，并完成静态、单元及 Windows 实机验证 | 已完成 |
| 5 | 将实施计划归档到 docs，提交并同步 GitHub 两个分支 | 已完成 |

## 阶段 1：固定产品边界

计划内容：

1. 将 `resolution_route = 1` 固定为手动模式，并在加载设置时修正 `mode = 1`、`auto_mode = false`。
2. 跳过路线 1 的安装路径扫描、游戏目录验证和旧目标宽高校验。
3. 主界面隐藏国服/国际服、旧目标分辨率；高级设置隐藏配置目录和旧自定义宽高。
4. 明确三个状态域的所有权和恢复触发条件，禁止跨状态域自动回滚。

完成标准：路线 1 的任何入口都不依赖 VALORANT 路径或 ini，自动模式不可触发，UI 不再暴露旧路线字段。

## 阶段 2：Monitor 生命周期与崩溃恢复

计划内容：

1. 枚举并禁用全部 `present` 且 `started` 的 Monitor devnode，不操作 Display Adapter。
2. 在 `%APPDATA%\valstretch\monitor-disable-transaction.json` 中只保存本次操作前的原设备状态。
3. 用户点击“开启监视器”时按逆序恢复本次禁用的设备。
4. 正常退出、`Drop` 和独立 watchdog 都执行 Monitor 恢复；任一设备恢复失败时继续处理其余设备并聚合错误。
5. Monitor 恢复流程不读取或修改桌面分辨率状态。

完成标准：手动禁用/开启成功，主进程异常终止后 watchdog 能恢复设备，事务成功恢复后被清理。

## 阶段 3：驱动模式与桌面模式

计划内容：

1. 通过统一模式目录支持多个预设和多个自定义宽高的批量创建。
2. NVIDIA 使用 NVAPI 完成 timing、枚举、试用、保存和精确删除。
3. AMD 先调用 `ADL2_Display_ModeTimingOverrideX3_Get` 获取完整 timing，再把 `ADLDisplayModeInfoX2` 交给 `ADL2_Display_ModeTimingOverrideX2_Set`。
4. 批量创建中任一项失败时，逆序删除本批已创建的模式，不删除操作前已存在的模式。
5. `%APPDATA%\valstretch\custom-mode-registry.json` 只登记 ValStretch 创建模式的精确身份；外部模式删除前要求再次确认。
6. `%APPDATA%\valstretch\manual-display-state.json` 只保存第一次手动切换前的完整桌面模式，后续切换不覆盖；只有用户显式恢复后才清理。

AMD timing override 的 Set/Delete 会立即持久化。实机驱动上的 `ADL2_Flush_Driver_Data` 固定返回错误，因此生产路径不调用 flush；持久化结果通过销毁 ADL context、创建新 context 并重新枚举验证，不提供成功 fallback。

完成标准：NVIDIA/AMD 模式可刷新、创建、切换和显式删除；Monitor 操作和 APP 退出不删除 custom mode，也不恢复桌面模式。

## 阶段 4：UI、设置与验证

计划内容：

1. 在路线 1 主界面提供 Monitor 开启/禁用、预设复选框、自定义待创建列表、创建、刷新、切换、删除和恢复原始分辨率控件。
2. 保留自动标签但禁用，确保路线 1 不显示区服、配置目录和旧目标宽高。
3. 驱动调用放入后台线程，所有失败回到 UI 明确展示；外部模式删除必须二次确认。
4. 更新中英文 i18n key 集合、设置校验、模块导出和技术文档。
5. 执行格式、单元、类型、Clippy、差异和 Windows 实机验证。

验证结果：

```text
cargo fmt --all -- --check              通过
cargo test --no-default-features --lib  68 passed, 0 failed, 6 ignored
cargo check --all-targets               通过
cargo clippy --all-targets              通过，仅保留项目既有警告
git diff --check                        通过
```

Windows 实机验证结果：

- Monitor 显式禁用和开启通过。
- 主进程异常终止后的 watchdog 恢复通过。
- AMD 模式创建、跨独立 ADL context 重新枚举、切换、显式恢复和删除生命周期通过。
- 测试结束后 AMD 测试模式、Monitor 事务、模式登记和桌面模式快照均已清理。
- UI 主界面和高级设置布局完成桌面截图检查，无控件重叠或不可见区域。

当前开发机的 Windows 主显示是 `GameViewer Virtual Display Adapter`，AMD 780M 对应另一个显示源，因此当前拓扑下 AMD GUI 刷新会明确报告无法精确映射虚拟主显示。这是环境限制和预期显式错误，不是 fallback；AMD 驱动模式生命周期已在可映射显示源上验证。

## 阶段 5：归档与同步

计划内容：

1. 将功能实现作为单个 Conventional Commit 提交。
2. 将现行行为写入 `technical.md`，把早期方案明确标记为历史分析。
3. 新增本文档，固化与 Agent 执行计划一致的阶段、完成标准和验证结果。
4. 将源码与计划同步到私有仓库 `ZyphrZero/valstretch-code` 的 `main` 和 `feature/monitor-disable-route`。
5. 通过 GitHub API 核对两个分支的远端提交 SHA。

## 模块交付映射

| 模块 | 本次职责 |
|---|---|
| `src/monitor_disable_route.rs` | Monitor 禁用事务、逆序恢复、正常退出与 watchdog 恢复 |
| `src/amd_adl.rs` | AMD ADL2 枚举、timing 生成、创建和删除 |
| `src/driver_modes.rs` | NVIDIA/AMD 统一模式目录、批量创建回滚、所有权和精确删除 |
| `src/manual_display_state.rs` | 首次桌面模式快照和用户显式恢复 |
| `src/display.rs` | 目标显示模式读取、切换与完整快照恢复 |
| `src/settings.rs` | 路线 1 手动约束和无安装路径校验 |
| `src/main.rs` | 后台任务、UI 回调、确认流程和状态同步 |
| `ui/app-window.slint` | 路线 1 手动操作台和驱动模式列表 |
| `ui/components.slint` | 紧凑复选框等共享控件 |

## 后续验证项

以下项目不构成当前实现缺口，但发布前应在目标硬件环境重复确认：

- 人工点击“加入”，确认自定义宽高进入待创建列表；此前坐标自动化未命中该按钮，但源码回调和列表逻辑已接通。
- 将 AMD 物理显示源设为主显示后，从 GUI 再执行一次刷新、创建、切换、恢复和删除闭环。
- 在 NVIDIA 实机上覆盖多个刷新率及多显示器拓扑，确认 NVAPI 精确目标映射和模式所有权判断。
