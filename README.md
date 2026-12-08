<p align="center">
  <img src="assets/branding/logo-mark.svg" width="112" alt="RustyKanali logo">
</p>

<h1 align="center">RustyKanali</h1>

<p align="center">A Windows utility for TRYX displays with local media playback and display controls.</p>

<p align="center">
  <a href="https://github.com/NATroutter/RustyKanali/actions/workflows/windows-release.yml"><img src="https://img.shields.io/github/actions/workflow/status/NATroutter/RustyKanali/windows-release.yml?branch=main&amp;style=for-the-badge&amp;label=Windows%20build" alt="Windows build"></a>
  <a href="#getting-started"><img src="https://img.shields.io/badge/Windows-x64-0078D4?style=for-the-badge&amp;logo=windows" alt="Windows x64"></a>
  <a href="#build-from-source"><img src="https://img.shields.io/badge/Built_with-Rust-CE422B?style=for-the-badge&amp;logo=rust" alt="Built with Rust"></a>
  <a href="https://github.com/NATroutter/RustyKanali/releases"><img src="https://img.shields.io/badge/GitHub-Releases-24292F?style=for-the-badge&amp;logo=github" alt="GitHub Releases"></a>
</p>

RustyKanali discovers TRYX devices through the Windows USB printer driver. On devices with playback support, it plays images, GIFs, and videos prepared locally with FFmpeg. The app does not collect PC statistics or telemetry.

- **Full-screen playback**, with independent left and right media on models that support split screen.
- **Crop and fit** with an interactive preview before encoding.
- **Recent media** with cached encodes and reusable split presets.
- **Brightness controls** and live playback progress in the desktop app.
- **Optional Windows service** for playback after closing the app or rebooting Windows.

## Device compatibility

Candidate devices appear in **Settings → Display devices** and in the `devices` command. The current source supports full-screen media playback and brightness control for the USB IDs below. These profiles apply to firmware that exposes the Windows USB printer interface.

RustyKanali uses the vendor and product IDs to find candidates. Before starting a playback session, the app or Windows service checks the firmware's reported TRYX product over that USB connection. If the device information query goes unanswered, the system configuration must report both the expected product and screen size. Candidates that give an unrelated reply or time out are skipped. The firmware identity check protects against accidental USB ID collisions. A device deliberately impersonating both the USB identity and the TRYX protocol can still pass it.

When multiple displays verify, **Settings → Display devices → Playback display** lets you select which one receives playback and brightness commands. The app remembers the selection, and an installed service shares its selection across Windows sessions. If the selected display is disconnected and one other verified display is connected, use **Use connected display** to switch to it.

| TRYX model | USB ID | Media resolution | Split screen |
| --- | --- | --- | --- |
| PANORAMA | `391A:1011`, `391A:10B1` | 2240 × 1080 | Yes |
| PANORAMA SE | `391A:1021`, `391A:1061` | 2240 × 1080 | Yes |
| PANORAMA SE V2 | `391A:1071` | 2240 × 1080 | Yes |
| PANORAMA WB | `391A:1031`, `391A:10A1` | 2240 × 1080 | Yes |
| STAGE ARGB 360 | `391A:1041` | 1440 × 720 | Yes |
| HOLO 360 | `391A:1051` | 640 × 480 | — |
| TURRIS 620 | `391A:2011` | 1280 × 720 | — |

**Only the PANORAMA SE (`391A:1021`) has been tested on physical hardware with RustyKanali.** Hardware for the other models and USB variants was unavailable for testing. Their support is based on the published USB protocol and device profiles. [TRYX device profile reference](https://github.com/DXVSI/Tryx-Linux-GUI/blob/production/src/printerproductprofile.cpp).

The `v0.1.0` release executable provides playback and brightness control on `391A:1021`.

## Getting started

RustyKanali runs on Windows x64. For media playback, connect a device with playback support listed above and install FFmpeg with the `libx264` encoder. Close the official KANALI app before starting playback so it releases the display.

1. Download `RustyKanali-<version>-x64.msi` from [Releases](https://github.com/NATroutter/RustyKanali/releases) and run it. The installer puts `RustyKanali.exe` in `C:\Program Files\RustyKanali` and adds RustyKanali to the Start menu. Running the installer for a newer version upgrades the app in place. Uninstall it from **Settings → Apps → Installed apps**.
2. In **Settings → FFmpeg**, use **Test FFmpeg** to verify automatic detection. For a custom location, turn off **Automatic detection** and choose the folder containing `ffmpeg.exe`. To install FFmpeg through the app, use the default download folder or choose an empty folder, then click **Download FFmpeg**.
3. In **Playback**, select media, adjust the crop or choose **Fit to frame**, then click **Done**. In **Fit to frame**, choose the color that fills the space around the media, or turn on **Pick from image** and click the preview to use a color from it. On a device that supports split screen, use the mode selector to choose **Full screen** or **Split screen**.
4. For split playback, choose media for both **Side A** and **Side B**. Once both sides are selected, changing either side applies the pair automatically. Switching to a mode with a complete selection applies that selection too. Click a thumbnail or split preset in **Recent media** to apply it again.

Processing progress appears at the bottom of the **Display** card. Playback status appears on the left of the top bar and service status on the right. **Settings → Display devices** shows the connected model, USB ID, supported layouts, firmware, and device app version when available.

Use **Settings → General → Create shortcut…** to put a Windows shortcut in a folder of your choice. The shortcut points to the copy of RustyKanali you currently have open.

The release page also has a portable `RustyKanali.exe`. It runs the app and the command line without installation, but it cannot install the Windows service. Use the installer for playback in the background. Windows asks for administrator approval if the folder requires it.

**Automatic detection** looks for FFmpeg through `RUSTYKANALI_FFMPEG`, then resolves `ffmpeg.exe` on PATH when no override is set. The app remembers your custom executable when you switch modes. The optional download uses `%LOCALAPPDATA%\RustyKanali\FFmpeg` by default.

**Settings → General → Automatic update checks** controls checks on launch and every 12 hours while open. **Check now** queries [GitHub Releases](https://github.com/NATroutter/RustyKanali/releases/latest) whenever you choose, even with automatic checks off. Use **Ignore** to dismiss that version or **Open latest release** to review and download it in your browser.

## Playback in the background

Standalone playback stops when the app closes and resumes the saved RustyKanali selection when it opens again. If the USB playback session drops, the top bar shows when the app is reconnecting. To keep the display playing after closing the app, install the optional service from **Settings → Windows service**. Installation hands off the saved display selection to the service. The service runs the installed `RustyKanali.exe`, so this option needs the app installed with the installer. If you stop or uninstall the service while the app is open, the app continues the same playback on its own.

The service runs under LocalService and checks the selected display's layout and media catalog before resuming playback. In **Settings → Windows service**, the manual **Start service** or **Stop service** button and the **Start service with Windows** switch become available after installation. Automatic startup is on by default and starts the service before sign-in. Turn it off to use manual startup. Windows asks for administrator approval for service changes, including changing the selected display while the service is stopped.

To update, run the installer for the newer version. It stops the service, replaces the executable and starts the service again when it was running or **Start service with Windows** is on. The service keeps its startup setting and selected display. Uninstalling RustyKanali also removes the service. Windows retries unexpected service exits so playback can reconnect when the display is available. GitHub release checks continue to work independently.

## Command line

Run `devices` to list connected TRYX models. The `inspect` and media commands use the connected display's profile.

```powershell
.\RustyKanali.exe probe
.\RustyKanali.exe devices
.\RustyKanali.exe inspect
.\RustyKanali.exe show "C:\Images\still.png"
.\RustyKanali.exe show "C:\Media\animation.gif" 120
.\RustyKanali.exe show "C:\Media\video.mp4" --keepalive
.\RustyKanali.exe stop
```

| Command | Purpose |
| --- | --- |
| `probe` | Count candidate TRYX USB printer interfaces without opening them. |
| `devices` | List candidate display models and their capabilities by USB ID. |
| `inspect` | Verify a TRYX display and read its device information and media catalog. |
| `show PATH [SECONDS\|--keepalive]` | Prepare and apply media. Optionally keep the connection open for 1–3600 seconds or until stopped. |
| `show-image PATH [SECONDS [PAUSE_SECONDS]\|--keepalive]` | Apply a still image. An optional second duration keeps the USB connection open after Ping stops for a receive-only diagnostic. |
| `stop` | End background playback and clear the service's saved startup playback state. |

`show` accepts PNG, JPEG, BMP, GIF, MP4, MOV, MKV, WebM, and AVI. The CLI fits media to the display's resolution and encodes video-only H.264. PANORAMA-family displays use raw H.264 at 30 fps and one-minute clips for still images. STAGE, HOLO, and TURRIS use an MXHD header and single-frame stills. Each encoded file must be under 64 MiB.

Exit codes are `0` for success, `1` for an operation failure, and `2` for invalid arguments.

## Build from source

Install the stable Rust MSVC toolchain and the MSVC C++ build tools with a Windows SDK. Run these commands from the **x64 Native Tools Command Prompt for VS 2022** or a shell configured with `vcvars64.bat`.

```powershell
git clone https://github.com/NATroutter/RustyKanali.git
cd RustyKanali
cargo fetch --locked --target x86_64-pc-windows-msvc
cargo build --locked --offline --release
```

The desktop, CLI, and Windows service are built into `target/release/RustyKanali.exe`.

To build the installer, install the [.NET SDK](https://dotnet.microsoft.com/download) and run the script below. It restores [WiX Toolset](https://wixtoolset.org/) v7 as a local .NET tool and writes the MSI to `target/installer`. The script accepts the WiX Toolset EULA for the build. Review the [Open Source Maintenance Fee](https://wixtoolset.org/osmf/) terms before you run it.

```powershell
.\installer\build.ps1
```

```powershell
cargo fmt --check
cargo clippy --locked --offline --all-targets -- -D warnings
cargo test --locked --offline
```

The Windows workflow builds and tests `main` and pull requests. A version tag builds the installer and the executable and creates a draft GitHub release with SHA-256 checksums.

## Reporting an issue

For a connection or playback problem, include the app version from **About**, the model and USB ID from **Settings → Display devices**, the firmware version if shown, and the error text. [Open a GitHub issue](https://github.com/NATroutter/RustyKanali/issues/new).

If Windows reports a USB descriptor failure (Code 43), it sees a device on the port but cannot identify it. Shut down the PC, switch off the power supply, then restore power and check **Settings → Display devices** again. RustyKanali keeps a USB read pending during Panorama playback to reduce idle-link drops reported for these displays. [Panorama USB disconnect investigation](https://github.com/DXVSI/Tryx-Linux-GUI/issues/28)

<details>
<summary>PANORAMA SE (391A:1021) hardware verification</summary>

On 6 December 2026, the Windows `usbprint.sys` driver discovered a PASE device with firmware `v2.0.6.20260713` and device app `v2.0.4.20260804`. A generated color-bar image was uploaded, matched in FileList at 153,844 bytes, and verified through configuration readback. The color bars remained visible during a 120-second Ping run and the display later went black after the process stopped.

A GIF uploaded through the desktop and an MP4 uploaded through the CLI passed FileList and configuration verification. Visual playback of those files and the result of a separate receive-only diagnostic are pending on-screen confirmation.

</details>

## Credits

RustyKanali is an independent Windows implementation by [NATroutter](https://github.com/NATroutter). It uses [FFmpeg](https://ffmpeg.org/) to prepare media and the [TRYX Linux GUI wire schema](https://github.com/DXVSI/Tryx-Linux-GUI/tree/production/protocol/wire-v1) as a USB protocol reference.
