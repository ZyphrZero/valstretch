<p align="right"><a href="README.md">简体中文</a> / <strong>English</strong></p>

<div align="center">

<img src="assets/logo/valorant.svg" width="88" alt="ValStretch icon">

# ValStretch

**True stretched resolution for VALORANT · 16:9 → 4:3**

Switches to a stretched 4:3 resolution when the game starts and restores your desktop when it exits.<br>Prefer to do it yourself? Manual mode switches with a button or a global hotkey.

<img src="https://img.shields.io/badge/OS-Windows%2010%20%2F%2011%20x64-0078d4?style=flat-square" alt="OS: Windows 10 / 11 x64">
<img src="https://img.shields.io/badge/GPU-NVIDIA%20%2F%20AMD-76b900?style=flat-square" alt="GPU: NVIDIA / AMD">
<img src="https://img.shields.io/badge/Servers-Global%20%2F%20CN-ff4655?style=flat-square" alt="Servers: Global / CN">
<img src="https://img.shields.io/badge/Free-local%20only%20%C2%B7%20no%20telemetry-2ea44f?style=flat-square" alt="Free: local only, no telemetry">
<a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-8250df?style=flat-square" alt="License: GPL-3.0-only"></a>

**[Download](https://github.com/ZyphrZero/ValStretch/releases)** · [Quick start](#quick-start) · [User guide (Chinese)](docs/knowledge_user/README.md) · [Video (Chinese)](https://www.bilibili.com/video/BV1r4Ks6pEn5) · QQ Group (Chinese) `941984012`

</div>

<p align="center">
  <img src="docs/images/readme-stretch.svg" width="860" alt="Left: a perfect circle on a native 1920×1080 16:9 screen. Right: a 1440×1080 4:3 image stretched horizontally by the GPU to fill the same 16:9 screen, turning the circle into a wide ellipse with no black bars">
</p>

> [!NOTE]
> ValStretch is free. It needs no account, has no cloud service or telemetry, and does everything on your PC. Beware of paid repackaged copies.

## What is 4:3 stretched?

A 16:9 monitor usually runs at `1920×1080`. With 4:3 stretched, the game renders at a 4:3 resolution such as `1440×1080`, and the GPU **stretches it horizontally** to fill the whole screen: no black bars, and players and objects look wider. The trade-off is a narrower horizontal field of view and a distorted aspect ratio.

Doing this by hand means creating a resolution in the GPU driver, editing the game config, switching the desktop resolution, and undoing all of it afterwards. ValStretch turns that into a single switch:

| Step | What ValStretch does |
| --- | --- |
| Resolution | Creates the 4:3 mode in the NVIDIA / AMD driver, or reuses an identical mode the driver already has |
| Game config | Finds the `GameUserSettings.ini` that Global or CN VALORANT actually uses and sets the display options from the Auto page (both **Fullscreen** and **Borderless fullscreen** support stretching with **Fill**; default: **Borderless fullscreen** + **Fill**). Turn off **Allow cfg modification** to skip this |
| Game starts | Once the game window is ready, temporarily disables the Monitor devices and switches through the `1280×882` guide mode to your chosen 4:3 target |
| Game exits | Re-enables the Monitor devices from this session and restores the desktop resolution and refresh rate you had before |
| GPU scaling | Reads and writes the driver directly from Advanced settings: NVIDIA **Full-screen + GPU**, AMD **Full panel + GPU scaling** |

```text
Start VALORANT → wait for game window → disable Monitor → 1280×882 guide → 4:3 target → stretched
Quit VALORANT  → re-enable Monitor → restore desktop resolution → wait for next game
```

## Interface

<p align="center">
  <a href="docs/images/readme-auto-en.png"><img src="docs/images/readme-auto-en.png" height="360" alt="Auto mode in dark theme: waiting for VALORANT with a 1440×1080 target"></a>
  &nbsp;
  <a href="docs/images/readme-manual-en.png"><img src="docs/images/readme-manual-en.png" height="360" alt="Manual mode in light theme: 1440×1080 active with Ctrl+F1 assigned"></a>
</p>
<p align="center"><sub>Auto (dark) and Manual (light) · rendered offscreen with sample data · select an image for the full-size view</sub></p>

## Quick start

Before you begin: you need Windows 10 / 11 x64, and **your primary display must be driven directly by an NVIDIA or AMD GPU**. On a laptop, running the game on the discrete GPU is not enough; the built-in panel must be wired to it (MUX / dGPU-only mode).

1. **Download and run.** Get `valstretch-<version>-windows-x64.zip` from [Releases](https://github.com/ZyphrZero/ValStretch/releases), extract the whole archive, run `valstretch.exe`, and accept the first-launch notice. No installer; don't run it from inside the archive viewer.
2. **Set GPU scaling.** In **Advanced settings**, choose **Full-screen** + **GPU** for NVIDIA, or **Full panel** with **GPU scaling** on for AMD (leave **Integer scaling** off). This is what makes the 4:3 image fill the screen without black bars.
3. **Create and pick a target.** On the **Auto** page, tick a preset under **Preset modes** that suits your display (see below) and click **Create resolutions**. Then click **Set target** on that entry in the mode list; it will show **Auto target**.
4. **Turn on auto stretch.** Enable **Monitor auto stretch**. Once the status says it is waiting for the game, launch VALORANT. Auto stretch needs administrator rights: if Windows shows a UAC prompt, choose **Yes**, then turn the switch on again after ValStretch restarts elevated.

After you quit the game, wait until the status returns to waiting; your monitors and desktop are then restored. See the [auto mode guide (Chinese)](docs/knowledge_user/02-auto-mode-quick-start.md) for every step and status message.

### Recommended resolutions

| Native resolution | Recommended 4:3 target | Notes |
| --- | --- | --- |
| `1920×1080` | `1440×1080` | Same height, width 1920 → 1440 |
| `2560×1440` | `1920×1440` | Same height, width 2560 → 1920 |
| Lower 4:3 | `1280×960` | Softer image, lighter GPU load |

New modes use your primary display's current refresh rate. `1280×882` is the guide mode used during auto switching and cannot be the final target.

## More features

| Use case | How |
| --- | --- |
| Switch on your own schedule | [Manual mode](docs/knowledge_user/03-manual-mode.md): disable monitors → apply `1280×882` and enter the game → set **Fullscreen** or **Borderless fullscreen** + **Fill** → apply your target. When done, click **Restore original** and enable the monitors |
| Switch from inside the game | Bind a global hotkey to any mode on the Manual page; it works while the game has focus and is unregistered when you return to Auto. [Resolutions and hotkeys](docs/knowledge_user/04-resolutions-and-hotkeys.md) |
| Resolutions beyond the presets | Tick **Custom**, enter width, height, and refresh rate, then create it |
| Play on both CN and Global | Each region keeps its own directory. Auto mode identifies the region from the running game; if the evidence is unclear, it skips the config edit instead of guessing |
| Convert mouse sensitivity | [Advanced settings](docs/knowledge_user/05-advanced-settings.md#3-鼠标灵敏度换算) converts 16:9 → 4:3 (× 0.75) and CS2 ↔ VALORANT both ways. It only calculates; nothing is written to the game |
| Run in the background | Tray icon, launch at startup, close to tray, and configurable on-screen notifications |
| Windows game settings | The [performance page](docs/knowledge_user/11-performance-optimization.md) toggles Game Mode, the controller Game Bar shortcut, background recording, and the High performance power plan; each change is written immediately and read back |
| Languages | 简体中文, 繁體中文 (Taiwan / Hong Kong), English, 日本語, 한국어, Русский |

## Before you use it

> [!WARNING]
> - Stretching widens the image and narrows your horizontal field of view; UI and crosshair areas look different too. If you're happy with native 16:9, you don't need this.
> - No third-party tool can guarantee your account is risk-free. Decide for yourself whether to use it.
> - Stretching temporarily disables Windows Monitor devices and needs administrator rights. On laptops, brightness control may stop working while they are disabled.
> - NVIDIA requires the driver's Control Panel component or the NVIDIA App (either one); AMD requires AMD Software. Virtual displays, streaming display drivers, or panels driven by integrated graphics may prevent ValStretch from identifying the primary display.
>
> See [before you start (Chinese)](docs/knowledge_user/01-before-you-start.md).

## Recovery and troubleshooting

> [!IMPORTANT]
> **Before upgrading, quit the game and confirm your monitors and desktop are back to normal, then replace the program.** Manual mode does not restore automatically: click **Restore original** and enable the monitors you disabled before you finish. If recovery fails, keep the recovery files; don't delete anything in `%APPDATA%\valstretch` to dismiss the warning. [Recovery guide (Chinese)](docs/knowledge_user/06-recovery-and-safety.md)

<details>
<summary><strong>Still seeing black bars?</strong></summary>

1. In VALORANT, use **Fullscreen** or **Borderless fullscreen** (both support stretching) with **Fill** enabled.
2. In Advanced settings, use **Full-screen** + **GPU** for NVIDIA, or **Full panel** + **GPU scaling** for AMD.
3. If NVIDIA still shows bars, turn on **Override NVIDIA scaling while gaming**; if that doesn't help, check the aspect-ratio setting in your monitor's OSD.

AMD users should read the [AMD guide (Chinese)](docs/knowledge_user/10-amd-guide.md). More symptoms are covered in [troubleshooting (Chinese)](docs/knowledge_user/07-troubleshooting.md#12-已经切换分辨率但仍然有黑边).

</details>

<details>
<summary><strong>Auto mode isn't doing anything?</strong></summary>

Check that your target shows **Auto target**, that the switch is waiting for the game, and that the game window has actually opened. A missing config directory or a read-only config file only affects the config edit; it does not stop the monitor switch. A failed game session isn't retried, so fix the reported cause and restart the game. [Troubleshooting (Chinese)](docs/knowledge_user/07-troubleshooting.md#5-自动拉伸无法开启)

</details>

<details>
<summary><strong>How do I verify a download or report a problem?</strong></summary>

From the extracted folder, run `Get-FileHash .\valstretch.exe -Algorithm SHA256` and compare the result with the exe entry in the release's `SHA256SUMS.txt`.

To report a problem, click **Export diagnostics** below the run log in Advanced settings, and include when it happened and the steps you took. Reports are never uploaded automatically, but they contain hardware identifiers and application paths, so review them before sharing publicly. [Reporting checklist (Chinese)](docs/knowledge_user/07-troubleshooting.md#33-提交问题反馈时提供什么)

</details>

## Build from source

On Windows x64 with stable Rust (MSVC toolchain) and the Windows SDK, run this from the repository root:

```powershell
cargo build --locked --release --bin valstretch
```

The executable is written to `target\release\valstretch.exe`.

## Documentation

- [User guide (Chinese)](docs/knowledge_user/README.md): setup, auto and manual modes, advanced settings, recovery, troubleshooting, and FAQ
- [Developer guide (Chinese)](docs/knowledge_base/README.md): architecture, modules, build, test, and release
- [Contributing guide (Chinese)](CONTRIBUTING.md): bug reports, development setup, coding rules, commit messages, and pull requests
- Videos (Chinese): [walkthrough](https://www.bilibili.com/video/BV1r4Ks6pEn5) · [how stretching works](https://www.bilibili.com/video/BV1d6NR6wECk)

## License

ValStretch is licensed under the [GNU General Public License v3.0 only (GPL-3.0-only)](LICENSE). Copyright © 2026 ZyphrZero and contributors.

- You may use, modify, and redistribute this project under GPL-3.0-only. Distributed binaries or derivative works must retain the original copyright and license notices and provide the corresponding source code under the same license.
- The embedded UI fonts (`Plus Jakarta Sans` and `JetBrains Mono`) are licensed under their respective SIL Open Font License 1.1 (OFL-1.1) terms.
