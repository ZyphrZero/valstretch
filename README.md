<p align="right"><strong>简体中文</strong> / <a href="README_EN.md">English</a></p>

<div align="center">

<img src="assets/logo/valorant.svg" width="88" alt="ValStretch 图标">

# ValStretch

**VALORANT 真实拉伸分辨率工具 · 16:9 → 4:3**

进游戏自动切到 4:3 拉伸分辨率，退出游戏自动恢复原来的桌面。<br>也可以在手动模式下按按钮或全局快捷键切换。

<img src="https://img.shields.io/badge/%E7%B3%BB%E7%BB%9F-Windows%2010%20%2F%2011%20x64-0078d4?style=flat-square" alt="系统：Windows 10 / 11 x64">
<img src="https://img.shields.io/badge/%E6%98%BE%E5%8D%A1-NVIDIA%20%2F%20AMD-76b900?style=flat-square" alt="显卡：NVIDIA / AMD">
<img src="https://img.shields.io/badge/%E5%8C%BA%E6%9C%8D-%E5%9B%BD%E6%9C%8D%20%2F%20%E5%9B%BD%E9%99%85%E6%9C%8D-ff4655?style=flat-square" alt="区服：国服 / 国际服">
<img src="https://img.shields.io/badge/%E5%85%8D%E8%B4%B9-%E6%9C%AC%E5%9C%B0%E8%BF%90%E8%A1%8C%20%C2%B7%20%E6%97%A0%E9%81%A5%E6%B5%8B-2ea44f?style=flat-square" alt="免费：本地运行 · 无遥测">
<a href="LICENSE"><img src="https://img.shields.io/badge/%E5%8D%8F%E8%AE%AE-GPL--3.0-8250df?style=flat-square" alt="协议：GPL-3.0-only"></a>

**[下载](https://github.com/ZyphrZero/ValStretch/releases)** · [快速上手](#快速上手) · [用户手册](docs/knowledge_user/README.md) · [视频教程](https://www.bilibili.com/video/BV1r4Ks6pEn5) · QQ 群 `941984012`

</div>

<p align="center">
  <img src="docs/images/readme-stretch.svg" width="860" alt="左：1920×1080 原生 16:9 画面中的正圆；右：1440×1080 的 4:3 画面被显卡横向拉满同一块 16:9 屏幕，正圆变成横向椭圆，没有黑边">
</p>

> [!NOTE]
> ValStretch 完全免费，无需账号，没有云端和遥测，所有操作都在本机完成。谨防收费的套壳版本。

## 什么是 4:3 拉伸

16:9 显示器的原生分辨率通常是 `1920×1080`。4:3 拉伸让游戏以 `1440×1080` 这样的 4:3 分辨率运行，再由显卡把画面**横向拉满**整块屏幕：左右没有黑边，人物和物体在水平方向显得更宽，代价是水平视野变窄、画面比例失真。

手动实现需要在显卡驱动里建分辨率、改游戏配置、切换桌面分辨率，打完还要逐项改回来。ValStretch 把这些步骤串成一个开关：

| 环节 | ValStretch 做什么 |
| --- | --- |
| 分辨率 | 在 NVIDIA / AMD 驱动中创建 4:3 分辨率；驱动里已有完全相同的模式时直接复用 |
| 游戏配置 | 找到国服 / 国际服实际生效的 `GameUserSettings.ini`，按自动页选项修正显示方式（「全屏」与「全屏窗口（无边框）」搭配「填充」均支持拉伸，默认「全屏窗口（无边框）」+「填充」）；可关闭「允许修改 cfg」 |
| 进游戏 | 游戏窗口就绪后临时禁用 Monitor 设备，经 `1280×882` 引导分辨率切到你选定的 4:3 目标 |
| 退游戏 | 重新启用本局禁用的 Monitor，恢复开局前的桌面分辨率和刷新率 |
| 显卡缩放 | 在高级设置中直接读写驱动：NVIDIA「全屏幕 + GPU」，AMD「整个面板 + GPU 缩放」 |

```text
启动 VALORANT → 等待游戏窗口 → 禁用 Monitor → 1280×882 引导 → 4:3 目标分辨率 → 拉伸中
退出 VALORANT → 重新启用 Monitor → 恢复原桌面分辨率 → 等待下一局
```

## 界面预览

<p align="center">
  <a href="docs/images/readme-auto-zh-CN.png"><img src="docs/images/readme-auto-zh-CN.png" height="360" alt="深色自动模式：1440×1080 已设为目标，正在等待游戏启动"></a>
  &nbsp;
  <a href="docs/images/readme-manual-zh-CN.png"><img src="docs/images/readme-manual-zh-CN.png" height="360" alt="浅色手动模式：1440×1080 正在使用，快捷键为 Ctrl+F1"></a>
</p>
<p align="center"><sub>自动模式（深色）与手动模式（浅色） · 使用示例数据离屏渲染 · 点击查看原图</sub></p>

## 快速上手

开始前请确认：Windows 10 / 11 x64，且**主显示器由 NVIDIA 或 AMD 显卡直接输出**。笔记本只让游戏使用独显并不够，内屏必须是独显直连。

1. **下载运行。** 从 [Releases](https://github.com/ZyphrZero/ValStretch/releases) 下载 `valstretch-<版本>-windows-x64.zip`，完整解压后运行 `valstretch.exe`，阅读并确认「使用须知」。免安装，不要在压缩软件里直接运行。
2. **设置显卡缩放。** 打开「高级设置」：NVIDIA 选「全屏幕」+「GPU」；AMD 选「整个面板」并开启「GPU 缩放」，「整倍缩放」保持关闭。这一步决定 4:3 画面能否横向拉满、不留黑边。
3. **创建并选定目标。** 在「自动」页的「预创建分辨率」中勾选适合你显示器的预设（见下表），点击「创建分辨率」；再在「可应用分辨率」列表中点击「设为目标」，该行会显示「自动目标」。
4. **开启自动拉伸。** 打开「Monitor 自动拉伸」开关，状态显示已开启并等待游戏启动后，再启动 VALORANT。自动拉伸需要管理员权限：出现 UAC 提示时选「是」，程序以管理员身份重启后重新打开开关。

退出游戏后，等状态回到等待游戏，显示器和桌面就恢复好了。完整步骤和各阶段状态说明见[自动拉伸快速上手](docs/knowledge_user/02-auto-mode-quick-start.md)。

### 推荐分辨率

| 显示器原生分辨率 | 推荐 4:3 目标 | 说明 |
| --- | --- | --- |
| `1920×1080` | `1440×1080` | 高度不变，宽度 1920 → 1440 |
| `2560×1440` | `1920×1440` | 高度不变，宽度 2560 → 1920 |
| 想要更低的 4:3 | `1280×960` | 画面更粗糙，帧数压力更小 |

创建时沿用主显示器当前刷新率。`1280×882` 是自动流程使用的引导分辨率，不能设为最终目标。

## 更多功能

| 场景 | 用法 |
| --- | --- |
| 自己控制切换时机 | [手动模式](docs/knowledge_user/03-manual-mode.md)：禁用监视器 → 应用 `1280×882` 进游戏 → 设为「全屏」或「全屏窗口（无边框）」并开启「填充」 → 应用目标分辨率；结束后点「恢复原始分辨率」并开启监视器 |
| 游戏内一键切换 | 在手动页给任一分辨率绑定全局快捷键，游戏在前台时也能触发；切回自动页即注销。[分辨率与快捷键](docs/knowledge_user/04-resolutions-and-hotkeys.md) |
| 预设以外的分辨率 | 勾选「自定义」，填写宽、高和刷新率后创建 |
| 国服和国际服都玩 | 两个区服分别保存目录；自动模式按运行中的游戏进程识别区服，证据不足时只跳过配置修正，不猜测区服 |
| 换算鼠标灵敏度 | [高级设置](docs/knowledge_user/05-advanced-settings.md#3-鼠标灵敏度换算)提供 16:9 → 4:3（× 0.75）及 CS2 ↔ VALORANT 双向换算，只做计算，不写入游戏 |
| 后台常驻 | 托盘运行、开机自启、关闭到托盘、屏幕通知位置与时长 |
| Windows 游戏设置 | [性能优化页](docs/knowledge_user/11-performance-optimization.md)：游戏模式、控制器启动 Game Bar、后台录制、高性能电源计划；开关即时写入并回读确认 |
| 多语言 | 简体中文、繁體中文（台灣 / 香港）、English、日本語、한국어、Русский |

## 使用须知

> [!WARNING]
> - 拉伸会让画面横向变宽、水平视野变窄，UI 和准星附近的观感也会变化。习惯原生 16:9 的玩家没有必要使用。
> - 任何第三方工具都无法保证账号零风险，是否使用请自行判断。
> - 拉伸过程会临时禁用 Windows Monitor 设备，需要管理员权限；笔记本在此期间亮度调节可能暂时失效。
> - NVIDIA 需要驱动自带的控制面板组件或 NVIDIA App（任一即可）；AMD 需要 AMD Software。虚拟显示器、串流显示驱动或核显输出的混合模式可能无法识别主显示器。
>
> 详见[开始前准备](docs/knowledge_user/01-before-you-start.md)。

## 恢复与排障

> [!IMPORTANT]
> **升级前先退出游戏，确认显示器和桌面已恢复，再替换程序。** 手动模式不会自动恢复：结束前请点击「恢复原始分辨率」，并开启本次禁用的监视器。恢复失败时保留恢复记录，不要删除 `%APPDATA%\valstretch` 中的文件来清除提示。[恢复与安全](docs/knowledge_user/06-recovery-and-safety.md)

<details>
<summary><strong>两侧仍有黑边？</strong></summary>

1. 游戏内显示模式设为「全屏」或「全屏窗口（无边框）」（两者均支持拉伸），并开启「填充」。
2. 高级设置中 NVIDIA 为「全屏幕」+「GPU」，AMD 为「整个面板」+「GPU 缩放」。
3. NVIDIA 仍有黑边时，开启「NVIDIA 缩放模式覆盖」；还不行再检查显示器 OSD 的宽高比设置。

AMD 用户参见 [AMD 显卡用户指南](docs/knowledge_user/10-amd-guide.md)，更多症状见[故障排查](docs/knowledge_user/07-troubleshooting.md#12-已经切换分辨率但仍然有黑边)。

</details>

<details>
<summary><strong>自动模式没有反应？</strong></summary>

先确认目标行显示「自动目标」、开关处于等待游戏状态，并且游戏窗口已经出现。配置目录缺失或配置只读只影响配置修正，不会阻止显示器切换。同一局失败后不会反复重试，请按提示处理后重启游戏。[故障排查](docs/knowledge_user/07-troubleshooting.md#5-自动拉伸无法开启)

</details>

<details>
<summary><strong>怎样校验下载或反馈问题？</strong></summary>

在解压目录运行 `Get-FileHash .\valstretch.exe -Algorithm SHA256`，与发布页 `SHA256SUMS.txt` 中的 exe 条目比较。

反馈时在「高级设置 → 运行日志」下方点击「导出诊断报告」，附上问题发生时间和操作步骤。报告不会自动上传，但包含硬件标识和应用路径，公开分享前请检查。[反馈清单](docs/knowledge_user/07-troubleshooting.md#33-提交问题反馈时提供什么)

</details>

## 从源码构建

在 Windows x64 安装 Rust stable（MSVC 工具链）及 Windows SDK 后，于仓库根目录运行：

```powershell
cargo build --locked --release --bin valstretch
```

生成的主程序位于 `target\release\valstretch.exe`。

## 文档

- [用户手册](docs/knowledge_user/README.md)：安装、自动 / 手动模式、高级设置、恢复、排障与常见问题
- [开发者知识库](docs/knowledge_base/README.md)：架构、模块、构建测试与发布
- [贡献指南](CONTRIBUTING.md)：报告问题、开发环境、编码规范、提交信息与 Pull Request
- 视频：[使用教程](https://www.bilibili.com/video/BV1r4Ks6pEn5) · [工作原理](https://www.bilibili.com/video/BV1d6NR6wECk)

## 开源协议

本项目基于 [GNU General Public License v3.0 only (GPL-3.0-only)](LICENSE) 开源。Copyright © 2026 ZyphrZero 及贡献者。

- 允许自由使用、修改和再分发；分发二进制程序或修改版本时，必须遵守 GPL-3.0-only，保留原作者版权声明与协议文本，并以相同协议公开对应完整源码。
- 界面嵌入字体 `Plus Jakarta Sans` 与 `JetBrains Mono` 分别遵循各自的 SIL Open Font License 1.1（OFL-1.1）。

## 友情链接

- [**LINUX DO**](https://linux.do/) — 新的理想型社区，真诚、友善、团结、专业，欢迎一起交流 Linux、开源项目与开发技术。
