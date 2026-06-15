# VALORANT 真实拉伸分辨率工具

一个用 **Rust + Slint** 编写的 Windows 小工具，用于把 VALORANT 设置为「真实拉伸」分辨率，并在游戏启动 / 退出时自动切换桌面分辨率与游戏配置。

> ⚠️ 本工具针对 **Windows** 平台（VALORANT 仅运行于 Windows）。采用「切换桌面到标准分辨率」的方案（等价于 NirCmd `setdisplay`）实现真实拉伸，**无需在显卡控制面板新增自定义分辨率**。原理见下文「拉伸原理」。

## 功能

1. **定位配置文件**：只需输入 VALORANT **安装根目录**（如 `F:\Riot Games\VALORANT`），
   程序自动补全 `live\ShooterGame\Saved\Config` 并查找其下所有
   `<UUID>\WindowsClient\GameUserSettings.ini`（可能有多个）。

2. **改写为拉伸配置**（改写前自动备份为 `GameUserSettings.ini.valbak`）：
   - `ResolutionSizeX/Y`、`LastUserConfirmedResolutionSizeX/Y` → 目标分辨率
   - `WindowPosX/Y` → `0`（窗口对齐左上角，桌面切到目标分辨率后正好铺满）
   - `bShouldLetterbox`、`bLastConfirmedShouldLetterbox` → `False`
   - `bUseDynamicResolution` → `False`
   - `LastConfirmedFullscreenMode`、`PreferredFullscreenMode` → `2`
   - 在 `HDRDisplayOutputNits=1000` 之后补一行 `FullscreenMode=2`

   改写是**幂等**的，并保留原文件的换行风格（CRLF）。

3. **自动化流程**：开启「自动模式」后，后台轮询 `VALORANT-Win64-Shipping.exe`：
   - 检测到游戏**启动** → 备份并改写所有 ini，记录当前桌面分辨率并切换到目标分辨率；
   - 检测到游戏**退出** → 从备份还原所有 ini，恢复原桌面分辨率；
   - 关闭程序 / 关闭自动模式时，若仍处于已应用状态会自动还原，避免残留。

## 目录结构

```
valorant-stretched-game/
├── Cargo.toml
├── build.rs                # 编译 Slint 界面
├── ui/
│   └── app-window.slint    # 界面
└── src/
    ├── lib.rs              # 核心逻辑库（与界面无关，可单测）
    ├── main.rs             # 界面与逻辑的连接
    ├── config.rs           # ini 查找 / 备份 / 还原 / 拉伸改写（含单元测试）
    ├── display.rs          # 桌面分辨率读取 / 切换（Win32 GDI）
    ├── process.rs          # VALORANT 进程检测（sysinfo）
    ├── monitor.rs          # 自动监控线程
    └── settings.rs         # 设置持久化
```

## 构建与运行（Windows）

需要安装 [Rust](https://rustup.rs/)（MSVC 工具链）。

```powershell
# 调试运行
cargo run

# 发布构建（无控制台窗口，体积更小）
cargo build --release
# 产物：target\release\valorant-stretched-game.exe
```

## 使用步骤

1. 打开程序，在 **① VALORANT 安装目录** 填入（或浏览选择）VALORANT 安装根目录，
   如 `F:\Riot Games\VALORANT`，点击「检测配置文件」（其下的 Config 会自动定位）。
2. 在 **② 目标分辨率** 填写目标宽高（或点常用预设）。推荐使用**标准 4:3 分辨率**
   （如 `1440×1080`、`1280×960`），这类分辨率本就在驱动模式列表里，**无需**新增自定义分辨率。
3. 二选一：
   - **手动**：点「应用拉伸配置」改写 ini（不改分辨率）；需要时点「恢复原始配置」。
   - **自动**：勾选 **④ 自动模式**，之后启动 / 退出游戏会自动切换与还原。

设置（目录、目标分辨率）会保存到 `%APPDATA%\valorant-stretched\settings.json`。

## 开发 / 测试

核心逻辑放在 `lib.rs`，与界面解耦，可在任意平台编译测试（无需 GUI 系统库）：

```bash
# 1) 仅编译/测试核心逻辑（不含界面，无需任何系统库）
cargo test --no-default-features --lib

# 2) 完整 Windows 构建的类型检查（在 Linux/WSL 上也能跑，仅检查不链接）
rustup target add x86_64-pc-windows-gnu   # 首次需要
cargo check --target x86_64-pc-windows-gnu
```

### 在 Linux / WSL 上直接 `cargo build` 会失败（已知现象）

本工具是 **Windows GUI 程序**。在 Linux 上构建带界面的版本时，slint 会依赖系统库
`fontconfig`（经 `yeslogic-fontconfig-sys` / `fontique`）。若系统未安装会报：

```
The system library `fontconfig` required by crate `yeslogic-fontconfig-sys` was not found.
```

解决办法（任选其一）：

- **在 Windows 上构建**（推荐，真正的目标平台）：`cargo build --release`。
- 在能用 `apt` 的 Linux 上安装依赖后再构建：
  `sudo apt install -y libfontconfig1-dev pkg-config`（运行 GUI 还需 OpenGL/字体等运行库）。
- 只想验证代码：用上面的 `--no-default-features --lib` 或 `--target x86_64-pc-windows-gnu`。

> 注：`RUST_FONTCONFIG_DLOPEN=1` 对当前 slint 版本无效（会改为卡在 `fontique`），不要用它绕过。

## 拉伸原理（为什么不需要在显卡面板新增自定义分辨率）

参考 `Valt-4-3`（NirCmd `setdisplay`）方案：真实拉伸 = **把桌面切到一个 4:3 标准分辨率**
（如 `1440×1080`）+ **游戏内关闭信箱黑边**（`bShouldLetterbox=False` 等）。

- `1440×1080`、`1280×960`、`1280×1024` 这些是 **VESA 标准模式**，本就在显卡 / 显示器的模式列表里，
  用 `ChangeDisplaySettingsEx`（等价于 NirCmd `setdisplay W H 32`）即可直接切换，**不必**像非标准分辨率那样去面板新增。
- 画面铺满（而非两侧黑边）由**缩放**决定：大多数显示器默认就是「铺满 / Full」。若仍有黑边，
  只需**一次性**把缩放设为全屏即可（与「新增自定义分辨率」是两回事）：
  - 显示器 OSD：把画面比例 / Scaling 设为「全屏 / Full」；或
  - NVIDIA 控制面板 → 调整桌面尺寸和位置 → 缩放模式选「全屏」、执行缩放的设备选「GPU」。

## 注意事项

- 切换分辨率使用 `ChangeDisplaySettingsEx`（动态切换当前会话），与 NirCmd `setdisplay` 同源；重启 / 注销后失效，较为安全。
- 若切换分辨率失败（返回码非 0），通常是该分辨率不被显示器 / 驱动支持，改用标准 4:3 分辨率即可。
- 备份文件为同目录下的 `GameUserSettings.ini.valbak`，仅在首次应用时创建，作为「原始配置」的快照。
