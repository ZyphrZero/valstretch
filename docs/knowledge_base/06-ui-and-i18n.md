# UI 与 i18n

## 1. UI 真相来源

ValStretch 的 GUI 不是在 Rust 中手写控件树。真相来源是：

| 文件 | 职责 |
|---|---|
| [`ui/app-window.slint`](../../ui/app-window.slint) | `AppWindow`、页面、对话框、ToastWindow 和根级 overlay |
| [`ui/components.slint`](../../ui/components.slint) | 共享按钮、输入、选择器、开关、Tips 等组件 |
| [`ui/theme.slint`](../../ui/theme.slint) | 明暗主题颜色和共享视觉常量 |
| [`src/app/`](../../src/app/) | 属性初始化、callback 实现、异步任务和窗口系统集成 |

`build.rs` 调用 `slint_build::compile_with_config("ui/app-window.slint", CompilerConfiguration::new().with_edition((1, 19)))`。生成的 Rust 类型由 `slint::include_modules!()` 引入，不能手工编辑生成文件。

### 更新 README 预览图

在 Windows 开发环境中运行 `cargo run --locked --example render-readme`。它用 Slint 软件渲染器在内存中绘制同一份 `AppWindow`，将中文和英文的自动、手动页以 2 倍像素密度导出到 `docs/images/`。显示器、模式列表和快捷键都是固定示例，不读取用户设置，不调用显示驱动，也不截取桌面。修改主界面后重新运行，检查四张 PNG，再与 README 一起提交。

## 2. 主窗口状态分组

`AppWindow` 暴露的属性可按所有权分组理解。

### 配置与视图

- `config-root`、`config-root-cn`、`config-root-intl`
- `config-region`
- `mode`、`auto-mode`

### Monitor 自动

- `monitor-auto-target-mode-id`
- `monitor-auto-guide-delay-ms`
- `monitor-auto-modify-cfg`、`monitor-auto-window-mode`、`monitor-auto-fill`：是否允许修改 cfg，以及用户选择的窗口模式和填充目标；不是从 INI 读出的当前值。关闭自动模式后才能编辑，取消「允许修改 cfg」不影响 Monitor 和桌面模式切换。
- `monitor-auto-phase-key`
- `monitor-route-active`
- 与目标/引导/配置状态有关的只读属性

### 驱动模式管理

- 模式行 model、busy 状态和 active 状态
- 预设选择、自定义宽高/刷新率
- 拖动排序 source/target/offset 状态
- 外部模式删除确认
- 快捷键编辑弹窗状态
- 首次原桌面模式是否可恢复

### 设置与系统状态

- 语言、主题、日志显示
- 开机启动、托盘、通知
- 灵敏度换算模式、输入和结果
- NVIDIA/AMD 缩放状态及可用性
- 关于、捐赠、免责声明

持久化字段最终以 `Settings` 为准。Slint property 默认值只是构造期值，不能替代设置 schema。

## 3. callback 分层

Slint callback 只表达用户意图，例如：

- `create-driver-modes(...)`
- `switch-driver-mode(string)`
- `delete-driver-mode(string, bool)`
- `disable-monitors()` / `enable-monitors()`
- `auto-mode-toggled(bool)`
- `convert-sens(string, int)`
- `scaling-override-changed(bool)`
- `persist-settings()`

Rust callback 实现应：

1. 再次检查当前状态和互斥条件。
2. 把阻塞系统调用放入后台线程。
3. 使用核心模块执行校验和事务。
4. 通过 `upgrade_in_event_loop` 回到 UI。
5. 更新 model、状态文案、日志和 Toast。
6. 仅在真正成功后持久化新值；驱动写入失败时回滚 UI。

不要只依赖 Slint `enabled` 属性作为事务安全检查，因为回调可能由快捷键、托盘、异步完成或程序逻辑触发。

### 驱动模式列表 ScrollView 合同

驱动模式行采用绝对定位，`ScrollView` 不会从这类子项自动推导内容高度。列表必须显式设置：

- `content-width = visible-width`，避免横向内容漂移。
- `content-height = max(visible-height, rows * row-step + bottom-padding)`，确保滚轮实际拥有可滚动范围。
- 内容容器高度等于 `content-height`。
- `mouse-drag-pan-enabled = false`，避免排序手柄的拖拽被 ScrollView 平移手势抢走。

排序指针要转换到滚动内容坐标，并在靠近上下边缘时由 16ms Timer 调整 `content-y`、同步重算目标行。只用源行局部 `mouse-y` 会在滚动后把目标算错，也无法把一行拖到当前可视区之外。相关契约由 `driver_mode_drag_can_cross_scroll_view_regions` 等 `ui_contract_tests.rs` 测试锁定。

### 灵敏度换算控件合同

三种模式的顺序固定为 `16:9 -> 4:3`、CS2 -> VALORANT、VALORANT -> CS2，对应 Rust `SensitivityConversion::from_index(0..=2)`。输入编辑或切换 segmented tabs 都调用 `convert-sens(input, index)`；输入框和结果框各占稳定的等宽空间，中间系数标签宽度固定，长结果不得推动布局。

计算和最多三位小数格式化来自 `sensitivity.rs`。Slint 只显示简写系数和解释 Tips，不重复实现公式。换算说明使用现有唯一窗口级 Tips overlay；调整 popup 高度或间距时仍要保持文本完整且不遮挡后续内容。

## 4. 软件渲染硬约束

Cargo 中 Slint 必须保持：

```toml
default-features = false
features = [
  "std",
  "backend-winit",
  "renderer-software",
  "unstable-fontique-012",
  "raw-window-handle-06",
  "compat-1-2",
]
```

`build.rs` 以 `CompilerConfiguration::with_edition((1, 19))` 编译 `.slint`，`slint!` 测试宏也声明 `#[edition = "1.19"]`。升级 Slint 时先阅读新版本的 edition 行为变化，再决定是否提升 edition。

禁止启用 femtovg、Skia、wgpu 或其他 GPU renderer。`i-slint-backend-winit` 的 Windows 直接依赖不是重复依赖：`app/window.rs` 需要 backend builder 的 window attributes hook，在 Toast HWND 创建时设置不激活和跳过任务栏。

软件 renderer 下需要特别关注：

- 大图像复制和逐帧 CPU 像素处理。
- clip、圆角和透明叠加的实际实现限制。
- 图标字体是否在禁用/hover/pressed 状态保持可见。
- 高频 Timer 中是否分配或替换整张图片。

## 5. 字体

项目嵌入：

- `PlusJakartaSans-VF.ttf`
- `JetBrainsMono-VF.ttf`

Slint 1.19 通过 `unstable-fontique-012` feature 提供 `slint::fontique_012::shared_collection()`，用它注册字体并配置 CJK 回落链。脚本标记使用 `fontique::Script::from_bytes(*b"Hani")`。该模块随 Fontique 大版本改名（`fontique_010` → `fontique_012`），升级 Slint 时同步 feature 名与模块路径。

字体初始化必须在依赖字体测量的 UI 稳定显示之前完成。新增语言时还要检查系统/嵌入回落是否覆盖字符集。

## 6. 翻译初始化屏障

Slint 的 `pure callback translate` handler 只能在 `AppWindow::new()` 返回后由 Rust 安装，但部分隐式文本尺寸会在构造期间先求值。项目使用：

```text
translations-ready = false
  -> AppWindow::new()
  -> Rust 安装 on_translate
  -> translations-ready = true
  -> 所有翻译绑定重新求值
```

不能删除这道屏障。否则依赖初始文本尺寸的组件可能缓存空字符串，表现为控件仍在但标签和提示消失。

## 7. Tips 唯一顶层 overlay

Slint 的 `z` 只在当前父级 stacking context 内有效。重复列表行、页面面板和后声明兄弟组件会覆盖局部 tooltip，即使按钮内部 `z` 很高。

当前设计：

```mermaid
flowchart LR
    T[Tips 触发器] -->|hover 时读取 absolute-position| S[TipsOverlayState]
    S --> O[AppWindow 最后声明的唯一 TipsOverlay]
    O --> C[在窗口坐标绘制卡片]
```

规则：

- `Tips` 只绘制问号触发器。
- hover 开始时发布窗口坐标、标题、正文、宽高。
- 所有页面和 Dialog 之后只声明一个 `TipsOverlay`。
- 新增使用点只配置内容和 popup 几何。
- 灵敏度解释等长文案必须给出足够的 popup 高度，并在目标语言下检查完整显示。
- `popup-x` 以触发器的绝对位置计算，`popup-width` 覆盖可读正文所需的设置行或统一容器宽度。`popup-height` 只是最小高度：`TipsOverlay` 按正文在实际宽度下换行后的 `preferred-height` 计算 `required-height`，取两者较大值，因此长文本、窄窗口和其他语言换行更多时卡片自动增高，不会截断。不要用过大的 `popup-height` 在标题和正文之间留白。
- 问号图标紧邻它说明的标签或控件。标签使用 `horizontal-stretch` 时，不能把 Tips 推到列末或两个控件之间；需要占满剩余空间时，让标签和 Tips 先按内容宽度排列，再用独立的弹性空白项填充。
- 禁止复制提示卡、添加页面级局部 z 修补或改回原生 `PopupWindow`。
- 不要监听 `absolute-position.changed`；当前已验证的 Slint 路径会在 change tracker 读取窗口位置与解析 item geometry 之间形成属性递归。

`ui_contract_tests::tips_use_one_window_level_overlay_above_every_sibling` 锁定该结构。

## 8. 主题切换

主窗口使用整页交叉淡化：

1. 切换前抓取一张旧主题窗口截图。
2. 保留软件渲染器输出的原始 RGBA：客户区不透明，无边框四角透明。
3. 立即同步新主题。
4. 把旧截图覆盖在新 UI 上。
5. Timer 以 8 ms 为间隔，按实际经过的时间计算 `theme-transition-progress`，不保证实机帧率。
6. 用 smoothstep 在 160 ms 的动画时长内淡出旧图。
7. 结束后释放截图并允许再次切换。

Timer 内只能更新进度，禁止逐帧生成、复制或 `set` 新 `Image`。Slint 精确锁定版本（当前 `1.19.1`），透明窗口 `take_snapshot()` 丢失 alpha 的问题自 `1.17.1` 起修复；不要降级到 `1.17.1` 以下，也不要重新用 `make_opaque()` 覆盖快照 alpha，否则会分别导致动画不可见或无边框圆角变成矩形。不要把交叉淡化改回逐帧 CPU alpha 蒙版。

相关测试：[UI 契约测试](../../src/ui_contract_tests.rs) `theme_crossfade_is_brief_and_reuses_one_snapshot_at_120_fps` 锁定时长、Timer 间隔与单截图复用；[主程序测试](../../src/app/tests.rs) `software_renderer_animates_spinner_and_preserves_transparent_snapshot_alpha` 用软件渲染器验证透明角和已绘制客户区的快照 alpha。

## 9. 性能优化页状态分层

性能页每一行必须分离两种状态：

- `selected`：用户刚拨动的即时写入目标值。
- `active`：Windows 注册表或电源 API 的当前回读结果。

开关只双向绑定 `selected`，拨动后通过 `set-performance-option` 在后台即时写入单个目标值。`app/settings_panel.rs::set_performance_status()` 按 Windows 回读结果同步 `active` 和 `selected`；绿色强调只表示当前目标已生效，不表示 ValStretch 管理了可恢复事务。写入失败不得自动回滚，必须刷新显示实际状态。

页面不提供“应用所选”、快照状态或恢复按钮；每个开关就是独立写入入口。页面保持一个外层卡片和四个无框分隔行，不得在卡片内再嵌套卡片。完整合同见 [Windows 性能优化子系统](12-performance-optimization.md)。

## 10. 主窗口与 Toast HWND

### 主窗口

主窗口永久使用应用内无边框标题栏：Slint 固定 `no-frame: true`，winit 创建 `ValStretch` HWND 时固定 `with_decorations(false)`，运行期不允许调用 `Window::set_decorations()`。应用内顶部栏始终显示标题、空白拖动区、最小化和关闭，同时保留返回、刷新、主题、性能优化、高级设置和关于等应用操作。旧开发版的 `borderless_window` 不属于当前设置 schema；加载旧文件时会被 `#[serde(default)]` 直接忽略，不会恢复原生标题栏，并在下次保存设置时自然移除。

窗口装饰不受页面切换、窗口高度动画、DPI 变化或设置持久化影响。托盘恢复仍通过 `take_snapshot()` / `request_redraw()` 清理 software renderer 的局部重绘缓存，但不得借此修改窗口装饰。

Window 底色必须透明，根客户区使用 `Theme.radius-window` 绘制四角；工具栏用圆角帽和矩形下半段只绘制顶部两角，并与客户区统一使用 `Theme.background`、不绘制底部分隔线，页面和 Dialog 之后覆盖 1px `Theme.border-strong` 圆角描边。不要给整窗内容增加圆角 `clip`：software renderer 不保证该裁切能作用于所有子项，窗口四角应由不透明客户区自身的圆角几何和透明窗口底共同形成。

不得通过 `SetWindowRgn`、DWM 圆角属性或改写 `WS_*` 重构主窗口非客户区。这些操作会让 Win10 / Win11 产生不同的窗口行为，并使 Slint software renderer 的局部重绘缓冲失效。系统 `CloseRequested` 和自绘关闭按钮都必须转交 `request_close()`，保留关闭到托盘和退出时恢复外部状态的语义。`raw-window-handle` 只用于设置主窗口图标等确实需要 HWND 的操作，不使用 `FindWindowW` 查找主窗口。

### Toast

Toast 的原生窗口标题固定为 `VS-Toast`，主程序轮询 `FindWindowW` 最长 2 秒取得 HWND。取得后：

- 使用 `GetDpiForWindow` 计算物理像素宽高和边距。
- 保持 `NOACTIVATE + TOOLWINDOW - APPWINDOW`。
- 按通知位置设置屏幕坐标。
- hover 时暂停倒计时，离开后继续剩余时长。

不能回到首次 `show()` 前读取 Slint `scale_factor()` 的实现；在 125% 等 DPI 下 HWND 尚未稳定，会造成裁切或短暂任务栏按钮。

## 11. 托盘交互

托盘是原生 Win32 独立线程：

- message-only window 接收托盘消息和 `WM_HOTKEY`。
- `Shell_NotifyIconW` 管理图标。
- `CreatePopupMenu` 构建“显示面板 / 退出”等菜单。
- 事件通过 channel 回到应用。

`NOTIFYICONDATAW.cbSize` 必须显式设置为 `size_of::<NOTIFYICONDATAW>()`。上游某些封装默认零初始化会使图标无法添加，因此项目不依赖 `tray-icon` crate。

最小化/隐藏到托盘不停止自动监控或快捷键。真正退出才触发状态机停止和资源注销。

## 12. i18n 资源

七个语言文件：

| 索引 | 文件 | `Language` |
|---:|---|---|
| `0` | `zh-CN.toml` | 简体中文 |
| `1` | `en.toml` | English |
| `2` | `zh-TW.toml` | 繁体中文（台湾） |
| `3` | `zh-HK.toml` | 繁体中文（香港） |
| `4` | `ja.toml` | 日本語 |
| `5` | `ko.toml` | 한국어 |
| `6` | `ru.toml` | Русский |

`build.rs` 在编译期解析七个 TOML，生成按 key 排序的扁平 dotted-path 静态表；`i18n.rs` 运行时直接二分查找，不解析 TOML、不构建 `HashMap`。例如：

```text
[runtime]
driver_mode_switch_failed = "..."

=> runtime.driver_mode_switch_failed
```

查询：

```rust
i18n::t(lang, "mode.auto")
i18n::tr(lang, "runtime.monitor_auto_applied", &[pid, width, height, hz])
```

缺 key 会 panic，不会回退到中文或 key 本身。

## 13. i18n 编译期校验

`build.rs::verify_translations()`：

- 以 `zh-CN.toml` 为 key 基准。
- 要求其他六个文件的 key 集合完全一致。
- 多一个或少一个 key 都 panic。
- 非字符串 TOML value 也 panic。

占位符不是构建门禁。[`supported_language_resources_preserve_placeholders`](../../src/i18n.rs) 单测按 key 比较各语言与中文的编号占位符：顺序可以不同，编号及各自出现次数必须相同。只跑 `cargo build` 检不出这类差异。

## 14. 文案修改规则

任何文案改动都必须同步更新全部七个语言文件，并为每种语言提供与中文语义一致的正式翻译；不能只改中文，也不能用中文、英文或 key 字符串临时占位。

### 修改已有文案

修改某个 key 的措辞时，同时更新七个 TOML 中同一 key 的译文，保持含义、引导步骤和界面名称一致。改变占位符编号或次数时，还要同步调整调用参数。

### 新增 key

必须一次性在七个 TOML 中添加同一个 key 及其正式译文，不能缺 key 或依赖 fallback。

### 删除/重命名 key

必须：

1. 更新所有 Slint `t()`/`ta()` 和 Rust `t()`/`tr()` 调用。
2. 同步删除/重命名七个 TOML。
3. 检查 `SettingsValidationError::i18n_key()`。
4. 检查 UI 契约测试中的字符串针。
5. 运行 `cargo test --locked --no-default-features --lib i18n::tests`，同时经过构建期 key 校验和占位符单测。

## 15. 用户错误文案合同

所有可见错误应包含：

1. **原因**：访问拒绝、文件只读、模式不存在、DLL 缺失等。
2. **对象**：完整文件路径、区服、显示设备、驱动或模式标签。
3. **行动**：用户现在具体做什么。
4. **重试点**：处理后点击哪个操作或如何重新启动。

示例结构：

```text
无法写入国服配置 <path>：文件和目录均为只读。
请完全退出 VALORANT 与 Riot Client，取消该文件及父目录的只读属性，
然后回到 ValStretch 重新开启自动拉伸。
```

不合格示例：

```text
操作失败（错误码 5）
```

日志可以保留调用链和系统错误，但 Toast 不能只展示底层 HRESULT。

## 16. UI 改动检查表

- 是否保持 software renderer feature 不变。
- 是否在 `.slint` 修改真相来源，而非生成代码。
- 新 callback 是否在 `src/app/` 对应子模块注册且有状态二次校验。
- 后台操作是否避免阻塞 Slint event loop。
- 文本是否在中文、英文、俄文等长字符串下不溢出。
- Tips 是否仍通过唯一根级 overlay。
- 重复列表浮层是否提升整行或使用统一 overlay，而非局部 z。
- 固定格式控件是否有稳定尺寸，动态内容不会推动布局。
- 绝对定位的 ScrollView 是否显式设置 viewport，拖拽能否跨可视区自动滚动。
- 灵敏度模式索引、显示系数、Rust 计算与三位小数格式是否保持一致。
- 主题的明/暗、hover、pressed、disabled 状态是否都可辨识。
- Toast 是否保持 DPI、NOACTIVATE、TOOLWINDOW 和无任务栏按钮合同。
- 新增或修改的文案是否已同步更新七个语言文件。
- 是否补充或更新 `src/ui_contract_tests.rs` 中相关 UI 契约测试。
- 是否在 Windows 桌面 DPI 100%、125%、150% 下检查关键页面。
