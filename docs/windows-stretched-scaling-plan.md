# VALORANT 原生分辨率可见性与替代拉伸方案研究计划

> 状态：研究计划，尚未授权新增产品路线
>
> 创建日期：2026-07-30
>
> 修订日期：2026-08-07
>
> 目标平台：Windows 10/11 x64

本文规划如何验证和筛选 VALORANT 真实拉伸的替代实现。核心前提是：**只改变活动桌面分辨率或输出缩放不足以绕过 VALORANT 的分辨率选择；只要物理 Monitor 仍可被枚举，游戏就能读取其原生/preferred 分辨率。**

当前“禁用 Monitor”路线的关键作用不是单纯触发一次显示模式刷新，而是在游戏选路期间停止 Monitor PnP devnode，使游戏无法继续从正常的 Monitor/EDID 路径取得物理面板原生分辨率。`1280x882` 引导模式、最终目标模式和输出铺满都发生在这个前提之后。

本文不是现行行为合同。当前实现仍以 [`technical.md`](technical.md)、[项目知识库](knowledge_base/README.md)和 [Monitor 自动模式合同](knowledge_base/11-monitor-auto-contract.md)为准。

## 1. 对原方案的修正

### 1.1 被否定的假设

原计划曾假设：

```text
4:3 CCD source
  + 16:9 target
  + DISPLAYCONFIG_SCALING_STRETCHED
  = 可以在 Monitor 保持正常枚举时形成第三条真实拉伸路线
```

这个推导只覆盖最终输出缩放，没有覆盖游戏在选择渲染/窗口分辨率之前对显示能力的探测。只要 Monitor 仍处于 present/started，VALORANT 仍可通过 Windows 暴露的显示身份、preferred mode 或 EDID 信息知道物理面板原生分辨率，然后维持或重建 16:9 状态。

因此：

- `DMDFO_STRETCH` 只能规定低分辨率图像如何铺满输出。
- `SetDisplayConfig` 只能修改活动 topology、source mode、target mode 和 scaling。
- NVIDIA/AMD 全屏缩放只能规定非原生画面如何缩放到面板。
- 自定义 timing 只能让目标模式进入驱动/Windows 模式目录。

以上能力都不会自动隐藏 Monitor 的原生/preferred 分辨率。它们是完成真实拉伸的后半段，不是当前 Monitor 路线的替代品。

### 1.2 修订后的硬门槛

任何候选方案在进入 VALORANT 实测前，必须先证明：

```text
游戏启动和选路期间
  -> 原物理 Monitor 的 native/preferred mode 不再通过候选可见路径暴露
  -> 游戏只能看到目标 4:3 能力，或无法取得物理原生能力
  -> 之后才评估活动模式和全屏铺满
```

如果方案仍让公共 Windows 显示接口返回原物理 Monitor 的 16:9 preferred/native mode，即使肉眼看到桌面被拉伸，也不再把它视为可行的 VALORANT 替代路线。

## 2. 当前路线为什么有效

### 2.1 事务顺序

现行自动路线的固定顺序是：

```text
等待 VALORANT 窗口 ready
  -> 保存完整原始桌面模式
  -> 保存 Monitor 状态并写 journal
  -> 启动 watchdog 并确认 ready
  -> 禁用全部原本 present && started 的 Monitor devnode
  -> 应用并验证 1280x882 引导模式
  -> 等待游戏窗口连续采用引导尺寸
  -> 应用并验证目标模式
  -> 游戏退出后逆序启用 Monitor
  -> 恢复完整原始桌面模式
```

状态机把 `DisablingMonitors`、`MonitorsDisabled` 放在引导/目标模式之前，[`monitor_disable_auto.rs`](../src/monitor_disable_auto.rs#L52) 的 phase 定义和 [`execute_transaction`](../src/monitor_disable_auto.rs#L794) 锁定了这一顺序。

### 2.2 真正改变的对象

[`monitor_device::disable_monitor`](../src/monitor_device.rs#L35) 非持久地停止 Monitor class devnode，不禁用 Display Adapter，也不使用 `CM_DISABLE_PERSIST`。实际系统调用由 [`monitor_disable_auto.rs`](../src/monitor_disable_auto.rs#L728) 在事务中执行。

该操作与以下动作不同：

| 动作 | 物理 Monitor/EDID 是否仍正常可见 | 是否解决原生分辨率可见性 |
|---|---:|---:|
| 切换桌面到 `1440x1080` | 是 | 否 |
| `DMDFO_STRETCH` | 是 | 否 |
| CCD `DISPLAYCONFIG_SCALING_STRETCHED` | 是 | 否 |
| NVIDIA/AMD 全屏缩放 | 是 | 否 |
| 创建 custom timing | 是 | 否 |
| 停止 Monitor devnode | 否或信息显著退化 | 当前实机路线有效 |

仓库已经记录：禁用 devnode 后 CCD target 的 `monitorDevicePath` 可能暂时为空，因此不能把该字段作为自定义模式所有权主键，见 [数据与配置](knowledge_base/05-data-and-configuration.md#12-驱动模式-registry-与排序)。这也是 Monitor 身份可见性发生变化的现有证据。

### 2.3 引导模式的职责

停止 Monitor devnode 只移除了原生分辨率信息来源，不能代替游戏窗口采用验证。现行路线随后仍需要：

1. 精确应用 `1280x882`。
2. 等待游戏窗口客户区连续三次采用 `1280x882`。
3. 尝试执行 `DwmFlush` 并重新确认 Windows 当前模式；禁用 Monitor 后的 `DWM_E_COMPOSITIONDISABLED (0x80263001)` 仅记录诊断警告。
4. 经过可取消的停留时间后切换最终目标。

对应实现位于 [`monitor_disable_auto.rs`](../src/monitor_disable_auto.rs#L740) 和 [`monitor_disable_auto.rs`](../src/monitor_disable_auto.rs#L848)。因此替代方案必须同时解决“隐藏原生能力”和“促使游戏采用目标尺寸”，不能只完成其中一项。

## 3. 原生分辨率可能暴露的表面

本计划不通过注入或 Hook 确认 VALORANT 具体调用了哪个 API，而是对游戏可合法访问的公共显示信息做外部观测。至少覆盖：

| 可见表面 | 典型信息 | 候选方案必须验证的结果 |
|---|---|---|
| Monitor PnP devnode/interface | instance ID、设备路径、started/present 状态 | 原物理 Monitor 不再正常枚举或不能提供原生能力 |
| EDID/monitor driver data | preferred timing、物理尺寸、厂商/产品 ID | 原 16:9 preferred timing 不再暴露 |
| CCD target preferred mode | target preferred 宽高和 signal info | 不返回原物理 native mode |
| CCD active path | source/target mode、scaling、monitor device path | 与候选方案声明一致 |
| GDI mode directory | 当前模式和可用模式列表 | 目标模式存在且可精确应用，但该项单独不算隐藏成功 |
| DXGI output/桌面输出信息 | output identity、desktop coordinates、mode list | 不应重新暴露原物理 preferred/native 能力 |
| 厂商显示 API | NVIDIA/AMD target 和 timing catalog | 仅用于诊断，不用私有结果伪造游戏不可见结论 |

成功标准不是“所有接口都没有任何显示器”，而是原物理面板的 native/preferred 分辨率在游戏选路期间不可取得。哪些字段必须消失，以当前禁用 Monitor 路线的实测快照为基准。

## 4. 候选方案重新评估

### 4.1 基线：禁用全部 present Monitor devnode

结论：**当前唯一已经进入实现且符合核心门槛的方案。**

优点：

- 非持久禁用，重启不会主动保持禁用状态。
- 不修改 Display Adapter、EDID 注册表或游戏进程。
- 已有严格 journal、watchdog、逆序恢复和错误聚合。
- 已与引导模式、目标模式和窗口尺寸验证组成完整状态机。

代价：

- 需要管理员权限。
- 操作全部 present Monitor，设备状态变化较重。
- 必须处理驱动重新枚举和崩溃恢复。

计划定位：继续作为默认路线和所有候选方案的对照组，不因替代研究而降级。

### 4.2 候选 A：只禁用游戏所在的目标 Monitor

机制仍是停止 Monitor devnode，但把范围从“全部 present Monitor”缩小为与目标 GDI/CCD source 精确映射的一个物理 Monitor。

潜在收益：

- 减少多屏环境的设备变更和恢复范围。
- 副屏可以保持正常工作。

关键风险：

- VALORANT 可能枚举其他仍 present 的 Monitor，并从中取得 16:9 native mode。
- 主屏 PnP、CCD target、GDI source 和游戏选择的 Monitor 必须精确映射，不能按主显示器数组第一个元素推断。
- 游戏可能在目标 Monitor 消失后重绑定到副屏身份。

计划定位：**唯一值得优先验证的软件候选，但它是现有机制的范围优化，不是全新的第三路线。**

### 4.3 候选 B：只改变活动 CCD/GDI/scaling

包括：

- `ChangeDisplaySettingsExW` 切目标分辨率。
- `DMDFO_STRETCH`。
- `SetDisplayConfig` + `DISPLAYCONFIG_SCALING_STRETCHED`。
- NVIDIA/AMD 全屏缩放。

结论：**不能作为原生分辨率隐藏方案。**

这些 API 可保留为只读/负面对照实验，用于证明“active mode 已变但 preferred/native 仍可见”。不再规划 `resolution_route = 2`，也不再为其设计独立 CCD 自动状态机、journal、UI 或设置字段。

### 4.4 候选 C：EDID override 或自定义 Monitor INF

理论上可以把目标 4:3 timing 声明为 preferred/native，从信息源上替换原生分辨率。

问题：

- 属于系统级、持久化的 Monitor driver/EDID 修改。
- 通常需要管理员权限、驱动安装或显示驱动重新枚举，部分场景需要重启。
- 错误 EDID 可能导致无信号、刷新率缺失、HDR/VRR/色彩能力丢失。
- 恢复不能依赖当前 GUI 进程的内存状态，发布和签名成本高。
- 它并不比当前非持久 `CM_Disable_DevNode` 更轻量或更容易恢复。

结论：**仅作为技术资料保留，不进入 ValStretch 实现。**

### 4.5 候选 D：虚拟 Monitor/IddCx

虚拟 Monitor 可以只公布目标 4:3 preferred mode，但要让用户在物理显示器上看到游戏，还必须解决：

- 物理 Monitor 是否继续 present 并暴露原生模式。
- 游戏窗口如何可靠绑定虚拟 output。
- 虚拟 surface 如何传输到物理屏幕。
- 额外 GPU copy、合成延迟、HDR/VRR 和保护内容限制。
- 驱动安装、签名、升级和卸载恢复。

如果物理 Monitor 继续正常枚举，核心问题仍未解决；如果把物理 Monitor 隐藏，又回到了需要停止/移除物理设备的机制。通过捕获或投影把虚拟画面转到物理屏幕还违反当前低延迟和禁止额外 GPU 呈现路径的边界。

结论：**不进入实现。**

### 4.6 候选 E：硬件 EDID 模拟器或外部 scaler

外部硬件可以向 GPU 只公布指定的 preferred mode，或者在 GPU 输出后执行非等比缩放。它能在系统外改变原生能力，但无法由 ValStretch 通用、可靠地配置和恢复。

结论：**可作为用户自行搭建的实验环境，不属于软件产品路线。**

### 4.7 候选 F：Hook 游戏的显示查询

拦截 `EnumDisplaySettings`、CCD、DXGI 或其他 API 可以向游戏伪造原生分辨率，但需要注入、Hook 或修改游戏进程可见行为。

结论：**明确禁止。** 不做 POC，不提供调试开关，也不把它作为其他方案失败后的 fallback。

## 5. 研究决策

当前决策如下：

1. 保留 `resolution_route = 0/1`，不新增第三路线。
2. 保持路线 `1` 为默认值，不修改现有自动状态机顺序。
3. `DMDFO_STRETCH/SetDisplayConfig` 从“候选生产实现”降级为原生可见性负面对照。
4. 新工作优先建立只读原生分辨率可见性探针。
5. 只对“精确禁用目标 Monitor，而非全部 Monitor”进行受控实机研究。
6. 若目标-only 禁用不能在多屏环境隐藏所有会影响游戏选路的 native mode，则维持现状，不增加兼容代码。

## 6. 分阶段计划

### 阶段 0：把关键前提写入现行技术资料

涉及文件：

- [`docs/technical.md`](technical.md)
- [项目全景](knowledge_base/01-project-overview.md)
- [核心流程](knowledge_base/03-core-workflows.md)
- [Windows 与驱动](knowledge_base/07-windows-and-drivers.md)
- [Monitor 自动模式合同](knowledge_base/11-monitor-auto-contract.md)

工作项：

1. 明确禁用 Monitor 的目的包括阻断游戏读取物理 Monitor native/preferred mode，而不只是刷新显示拓扑。
2. 明确 active desktop mode、custom timing、output scaling 和 native capability visibility 是四个不同状态域。
3. 明确只修改 CCD/GDI/scaling 不能替代 Monitor 禁用。
4. 把该前提加入未来修改 Monitor 自动状态机的评审清单。

完成门禁：

- 文档不再把 Monitor 禁用描述成可由单纯 `SetDisplayConfig` 等价替换的步骤。
- 当前代码行为没有改变。

### 阶段 1：扩展只读显示身份探针

涉及文件：

- [`src/display_target.rs`](../src/display_target.rs#L61)
- [`src/bin/display-probe.rs`](../src/bin/display-probe.rs)
- [`docs/knowledge_base/07-windows-and-drivers.md`](knowledge_base/07-windows-and-drivers.md)

新增只读观测字段：

- CCD target preferred mode 宽高和 signal info。
- active source/target mode 和 scaling。
- Monitor interface/device path、instance ID、started/present 状态。
- 可读取时的 EDID preferred timing 摘要和 EDID 哈希，不输出无关原始数据。
- GDI 当前模式及目标刷新率。
- 厂商 display ID 映射状态。

约束：

- `display-probe` 保持只读，不增加 `--disable`、`--apply` 或隐藏写入行为。
- 读取失败是结构化 `Failed(reason)`，不把缺失转换成空对象或第一个候选。
- 不推断 VALORANT 使用了哪个 API，只记录 Windows 当前公开状态。

完成门禁：

- 同一次采样可以把 PnP Monitor、CCD target、GDI source 和厂商 display ID 唯一关联。
- 原生状态下能读到并报告物理 Monitor preferred/native 分辨率。
- 单元测试覆盖 preferred mode 缺失、重复 target、EDID 不可读和身份歧义。
- `cargo run --bin display-probe` 仍不会修改系统。

### 阶段 2：建立原生可见性状态矩阵

使用同一台机器、同一目标模式，在以下状态分别运行只读 probe：

| 状态 | 目的 |
|---|---|
| 原生桌面 + Monitor started | 基线 |
| 4:3 active GDI mode + Monitor started | 证明切 active mode 不等于隐藏 native |
| 4:3 + GPU/CCD stretched + Monitor started | 证明 output scaling 不等于隐藏 native |
| 目标 Monitor disabled、其他 Monitor started | 验证目标-only 候选 |
| 全部原本 started Monitor disabled | 当前有效路线基线 |

每次采样记录：

```text
Monitor present/started
Monitor device/interface path
EDID preferred timing
CCD target preferred mode
CCD active source/target/scaling
GDI current mode
其他显示器暴露的 native modes
```

执行约束：

- Monitor 禁用/恢复必须通过现有手动事务入口，不由 probe 修改。
- 禁用前已有 journal 且 watchdog ready。
- 每次采样后先完成 Monitor 和桌面恢复，再进入下一个状态。
- 采样失败不继续下一个状态，先按错误完成恢复。

完成门禁：

- 用结构化 diff 证明哪些 native/preferred 信息只在禁用 Monitor 后消失或退化。
- 用结构化 diff 证明 `DMDFO/CCD stretched` 仍暴露哪些原生信息。
- NVIDIA 和 AMD 各至少完成一台设备的完整矩阵。

### 阶段 3：目标 Monitor-only 实机实验

此阶段只在阶段 2 证明“禁用目标 Monitor 后原目标 native/preferred 信息确实不可见”时开始。

实现边界：

- 不新增产品路线。
- 不修改默认行为。
- 使用 Windows ignored integration test 或明确标记的开发构建开关。
- 开关不进入 release/dist 包。
- 仍复用现有 journal、watchdog、模式精确验证和恢复合同。

实验步骤：

1. 用 [`display_target`](../src/display_target.rs#L61) 精确解析游戏目标 GDI source 对应的 Monitor instance ID。
2. 保存全部 present Monitor 状态，但只停止精确目标实例。
3. 应用并验证 `1280x882` 引导模式。
4. 等待 VALORANT 窗口连续三次采用引导尺寸。
5. 应用并验证目标模式。
6. 游戏退出或失败后恢复目标 Monitor，再恢复完整原桌面模式。
7. 用扩展后的 `display-probe` 记录实验前、中、后的 native visibility。

实机矩阵：

- 单屏 NVIDIA、单屏 AMD。
- extend 双屏，游戏在主屏。
- extend 双屏，副屏原生分辨率与主屏相同。
- extend 双屏，副屏原生分辨率与主屏不同。
- 国服、国际服。
- `1440x1080`、`1280x960`，设备支持时增加 `1920x1440`。
- 60/144/240Hz 至少各一组。

完成门禁：

- 游戏窗口连续三次精确采用目标 4:3 客户区。
- 画面无黑边，参考几何物相对横向尺度与理论值误差不超过 `2%`。
- 副屏仍 started 时，游戏不会从副屏 native mode 恢复 16:9。
- 正常退出、停止、引导失败、目标失败和主进程崩溃全部恢复成功。
- 连续 20 个游戏周期无 native mode 泄漏、刷新率漂移或残留 journal。

### 阶段 4：产品决策

只有两种允许的结论：

#### 结论 A：目标-only 禁用通过全部门禁

把它作为现有路线 `1` 的范围收缩进行设计评审：

- 默认仍禁用全部 Monitor，直到更多硬件覆盖完成。
- 若公开目标-only 行为，必须是显式、可检测的能力分支，不得失败后静默改成全部禁用。
- journal 继续保存完整原状态，但明确记录本事务计划停止的实例集合。
- 文档和 UI 必须说明副屏保持工作的前置条件和已验证 topology。

#### 结论 B：目标-only 任一关键矩阵失败

- 保持现行“禁用全部 present && started Monitor”不变。
- 不新增兼容路径、不猜测失败设备、不按分辨率选择替代 Monitor。
- 将失败证据写入研究结论，关闭该候选。

不存在“目标-only 失败后自动改为 CCD stretched”的第三种结论，因为 CCD/GDI/scaling 不解决原生分辨率可见性。

### 阶段 5：测试与合同固化

如果阶段 4 选择结论 A，至少补齐：

- PnP/CCD/GDI/厂商身份唯一映射测试。
- 目标实例缺失、重复、已停止和不可禁用测试。
- journal 中目标集合的严格 schema 和未知字段拒绝。
- 应用顺序：journal -> watchdog ready -> disable target -> guide -> target。
- 恢复顺序和 best-effort 错误聚合。
- 副屏存在时的操作锁定和错误文案。
- 旧 journal 加载行为和 schema version 决策。
- 当前“全部禁用”行为的回归测试。

如果阶段 4 选择结论 B，只提交只读 probe、研究记录和文档修正，不修改产品事务。

## 7. 验收标准

研究计划完成必须满足：

- [ ] 文档明确 native/preferred visibility 是输出缩放之前的硬门槛。
- [ ] `display-probe` 能只读报告 PnP、EDID、CCD preferred、active mode 和 GDI mode。
- [ ] 结构化证据证明 active 4:3、`DMDFO_STRETCH` 和 CCD stretched 不会隐藏物理 native mode。
- [ ] 结构化证据记录当前全部 Monitor 禁用时哪些身份/能力字段消失或退化。
- [ ] NVIDIA 和 AMD 各完成至少一套可见性矩阵。
- [ ] 目标-only 候选通过全部实机门禁，或被明确关闭。
- [ ] 没有新增 `resolution_route = 2`、游戏 Hook、捕获投影、EDID 写入或虚拟显示驱动。
- [ ] 任何 Monitor 写操作都发生在 journal 落盘且 watchdog ready 之后。
- [ ] 恢复失败保留 journal，并向用户显示准确的处理和重试步骤。
- [ ] 默认路线、旧设置和现有自动模式行为保持不变。

## 8. 停止条件

出现任一条件即停止候选实现：

1. 物理 Monitor 的原 native/preferred mode 仍可通过任一已确认会影响游戏选路的表面取得。
2. 目标 Monitor 停止后，VALORANT 会从仍 started 的副屏获取 native mode 并恢复 16:9。
3. 必须 Hook、注入或伪造游戏进程的 API 返回值。
4. 必须写 EDID override、安装 Monitor driver 或重启系统才能完成临时游戏周期。
5. 必须通过捕获、投影或虚拟 surface 把画面二次呈现到物理屏幕。
6. 正常退出或崩溃后不能可靠恢复 Monitor 和完整桌面模式。
7. 只能靠静默禁用更多设备、近似选择显示目标或其他 fallback 才能成功。

## 9. 风险与缓解

| 风险 | 后果 | 缓解 |
|---|---|---|
| 把 active mode 当成 native capability | 重复错误设计 | probe 同时读取 active mode 和 target preferred/EDID |
| 误判 VALORANT 使用的具体 API | 针对错误接口优化 | 不注入确认 API；以公共可见面和实机行为双重验收 |
| 目标 Monitor 映射错误 | 禁用错误设备 | 要求 PnP、CCD、GDI 和厂商身份唯一闭环 |
| 副屏泄漏 native mode | 游戏恢复 16:9 | 多屏矩阵作为目标-only 的硬门禁 |
| probe 意外修改系统 | 破坏只读诊断合同 | `display-probe` 不提供写操作；写操作只走现有事务 |
| Monitor 恢复失败 | 用户显示环境异常 | 保留 journal、best-effort 恢复、watchdog 和可操作错误 |
| 研究代码进入发布包 | 暴露未验证功能 | 实验只放 ignored test/开发 cfg，release 前有源码合同测试 |
| EDID/虚拟显示方案范围膨胀 | 高风险驱动项目 | 在本计划中明确排除，不建立 fallback 抽象 |

## 10. 验证命令

文档和核心测试：

```powershell
cargo fmt --all -- --check
cargo test --no-default-features --lib
cargo test --bin valstretch -- --test-threads=1
cargo clippy --all-targets -- -D warnings
git diff --check
```

只读显示探针：

```powershell
cargo run --bin display-probe
```

正式主程序构建：

```powershell
cargo build --release --bin valstretch
cargo check --target x86_64-pc-windows-gnu
```

所有会改变 Monitor 状态的 ignored test 都必须要求显式环境变量确认，并在第一次设备修改前启动独立恢复 helper。普通测试和 `display-probe` 不得改变系统状态。

## 11. 外部技术依据

- Microsoft Learn：[`DISPLAYCONFIG_TARGET_PREFERRED_MODE`](https://learn.microsoft.com/windows/win32/api/wingdi/ns-wingdi-displayconfig_target_preferred_mode)
- Microsoft Learn：[`DisplayConfigGetDeviceInfo`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-displayconfiggetdeviceinfo)
- Microsoft Learn：[`SetDisplayConfig`](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-setdisplayconfig)
- Microsoft Learn：[`DEVMODEW` 与 `DMDFO_STRETCH`](https://learn.microsoft.com/windows/win32/api/wingdi/ns-wingdi-devmodew)
- Microsoft Learn：[Scaling the Desktop Image](https://learn.microsoft.com/windows-hardware/drivers/display/scaling-the-desktop-image)
- Microsoft Learn：[Overriding Monitor EDIDs](https://learn.microsoft.com/windows-hardware/drivers/display/overriding-monitor-edids)
- Microsoft Learn：[Indirect Display Driver Model](https://learn.microsoft.com/windows-hardware/drivers/display/indirect-display-driver-model-overview)
