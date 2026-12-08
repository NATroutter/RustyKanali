<p align="center">
  <img src="assets/branding/logo-mark.svg" width="112" alt="RustyKanali logo">
</p>

<h1 align="center">RustyKanali</h1>

<p align="center">Local media playback and display controls for TRYX cooler displays on Windows and Linux.</p>

<p align="center">
  <a href="https://github.com/NATroutter/RustyKanali/actions/workflows/release.yml"><img src="https://img.shields.io/github/actions/workflow/status/NATroutter/RustyKanali/release.yml?branch=main&amp;style=for-the-badge&amp;label=Build" alt="Build"></a>
  <a href="#windows"><img src="https://img.shields.io/badge/Windows-x64%20%7C%20ARM64-0078D4?style=for-the-badge&amp;logo=windows" alt="Windows x64 and ARM64"></a>
  <a href="#linux"><img src="https://img.shields.io/badge/Linux-x64%20%7C%20ARM64-FCC624?style=for-the-badge&amp;logo=linux&amp;logoColor=black" alt="Linux x64 and ARM64"></a>
  <a href="#build-from-source"><img src="https://img.shields.io/badge/Built_with-Rust-CE422B?style=for-the-badge&amp;logo=rust" alt="Built with Rust"></a>
  <a href="https://github.com/NATroutter/RustyKanali/releases"><img src="https://img.shields.io/badge/GitHub-Releases-24292F?style=for-the-badge&amp;logo=github" alt="GitHub Releases"></a>
</p>

RustyKanali finds TRYX displays on USB and plays images, GIFs and videos on them. FFmpeg prepares the media on your PC. The app has no telemetry. It reads PC statistics only to show them on your local display when you turn on System info, and never sends them anywhere.

- **Full-screen playback**, with separate left and right media on models that support split screen.
- **System info** with live sensor values, text and a clock over your media, laid out in a drag and drop editor.
- **Crop, fit and trim** with an interactive preview before encoding.
- **Recent media** with cached encodes and reusable split presets.
- **Brightness controls** and live playback progress.
- **Tray icon** that keeps playback running after you close the window.
- **Optional background service** that keeps the display playing after you close the app or restart the PC.

## Device compatibility

Connected displays appear in **Settings → Display devices** and in the `devices` command. RustyKanali supports full-screen playback and brightness control for the USB IDs below.

RustyKanali uses the vendor and product IDs to find candidates. Before a playback session starts, the app or service checks the TRYX product that the firmware reports over the same USB connection. If the device does not answer that query, the reported configuration must match both the expected product and the screen size. Candidates that give an unrelated reply or time out are skipped. This check protects against accidental USB ID collisions. A device that deliberately imitates both the USB identity and the TRYX protocol can still pass it.

When more than one display passes the check, **Settings → Display devices → Playback display** selects the one that receives playback and brightness commands. The app remembers the choice, and the background service keeps its own copy. If the selected display is disconnected and one other verified display is connected, **Use connected display** switches to it.

| TRYX model | USB ID | Media resolution | Split screen |
| --- | --- | --- | --- |
| PANORAMA | `391A:1011`, `391A:10B1` | 2240 × 1080 | Yes |
| PANORAMA SE | `391A:1021`, `391A:1061` | 2240 × 1080 | Yes |
| PANORAMA SE V2 | `391A:1071` | 2240 × 1080 | Yes |
| PANORAMA WB | `391A:1031`, `391A:10A1` | 2240 × 1080 | Yes |
| STAGE ARGB 360 | `391A:1041` | 1440 × 720 | Yes |
| HOLO 360 | `391A:1051` | 640 × 480 | No |
| TURRIS 620 | `391A:2011` | 1280 × 720 | No |

**Only the PANORAMA SE (`391A:1021`) has been tested on physical hardware, and only on Windows.** The other models and USB variants were not available for testing. Their support follows the published USB protocol and device profiles ([TRYX device profile reference](https://github.com/DXVSI/Tryx-Linux-GUI/blob/production/src/printerproductprofile.cpp)). The Linux build passes its automated tests on Debian, Ubuntu and Fedora, but nobody has run it with a physical display yet. Reports are welcome.

## Getting started

Close the official KANALI app before you start playback, so it releases the display. Download the package for your system from [Releases](https://github.com/NATroutter/RustyKanali/releases).

### Windows

RustyKanali runs on Windows 10 and 11, on x64 and ARM64 PCs.

1. Download `RustyKanali-<version>-x64.msi`, or `RustyKanali-<version>-arm64.msi` for an ARM64 PC, and run it. The installer puts `RustyKanali.exe` in `C:\Program Files\RustyKanali` and adds RustyKanali to the Start menu. Remove it from **Settings → Apps → Installed apps**.
2. Install FFmpeg with the `libx264` encoder, or let RustyKanali download it. In **Settings → FFmpeg**, turn off **Automatic detection**, keep the default download folder or choose an empty one, then select **Download FFmpeg**. With automatic detection on, RustyKanali uses `RUSTYKANALI_FFMPEG` when it is set, otherwise `ffmpeg.exe` on PATH. Select **Test FFmpeg** to check the result.

The release page also has a portable `RustyKanali-x64.exe` and `RustyKanali-arm64.exe`. They run the app and the command line without installation, but they cannot install the Windows service. **Settings → General → Create shortcut…** puts a shortcut to the open copy in a folder of your choice. Windows asks for administrator approval if that folder requires it.

### Linux

RustyKanali runs on Debian 12, Ubuntu 22.04 and newer, Fedora and their derivatives, on x64 and ARM64 (aarch64). The packages add the app to the application menu and install a udev rule that gives the signed-in user access to TRYX displays.

#### Debian, Ubuntu and derivatives

```sh
sudo apt install ./rustykanali_<version>-1_amd64.deb    # or _arm64.deb
```

APT installs FFmpeg and pkexec with the package.

#### Fedora and derivatives

```sh
sudo dnf install ./rustykanali-<version>-1.x86_64.rpm   # or .aarch64.rpm
```

Fedora's default `ffmpeg-free` package has no `libx264` encoder, which RustyKanali needs. Enable [RPM Fusion](https://rpmfusion.org/Configuration) and switch to its FFmpeg build:

```sh
sudo dnf swap ffmpeg-free ffmpeg --allowerasing
```

Unplug and reconnect the display after you install the package, so the new udev rule applies. RustyKanali detaches the kernel printer driver (`usblp`) from the display while it uses it.

To remove RustyKanali, run `sudo apt remove rustykanali` or `sudo dnf remove rustykanali`. `sudo apt purge rustykanali` also deletes the service settings.

### Playing media

1. In **Playback**, select media. Adjust the crop or choose **Fit to frame**, then select **Done**. In **Fit to frame**, choose the color that fills the space around the media, or turn on **Pick from image** and click the preview to use a color from it.
2. For a video or GIF, drag the handles of the **Trim** bar to play only part of it. The preview shows the frame at each handle.
3. On a display that supports split screen, choose **Full screen** or **Split screen**. For split playback, choose media for **Side A** and **Side B**. When both sides have media, changing either side applies the pair at once.
4. Select a thumbnail or split preset in **Recent media** to play it again.

Processing progress appears at the bottom of the **Display** card. Playback status appears on the left of the top bar and service status on the right. **Settings → Display devices** shows the connected model, USB ID, supported layouts, firmware and device app version when available.

## System info

**System info** puts live text over the media on the display: sensor values such as CPU and GPU temperature, load, clocks, fans and memory, your own text and a clock. It can also add rectangles, ellipses and lines. System info is off by default. While **Show on display** is off, RustyKanali sends nothing to the display and the background service reads no sensors. The page itself reads the sensors for its live preview while it is open.

### The editor

1. Open **System info** and drag a **Sensor**, **Text**, **Clock**, **Rectangle**, **Ellipse** or **Line** from the left column onto the canvas.
2. Drag an element to move it, or drag its right or bottom edge to resize it. Elements snap to the grid. Hold **Alt** to place them freely. Arrow keys move the selection by one grid step, **Shift** and an arrow key by one pixel.
3. Set the sensor, text, font, colors, background and position in the right column. **Ctrl+Z** and **Ctrl+Y** undo and redo, **Ctrl+D** duplicates and **Delete** removes the selection.
4. Turn on **Show on display** and choose how often the values update in **Update every**.

The display firmware draws the text, so text changes appear within one update. Shapes are part of the media. After you change shapes, select **Apply to media** in the banner. RustyKanali encodes the shapes into the media that plays now. When nothing from RustyKanali plays, it shows the shapes on a black background. **Discard** returns to the shapes on the display. **Import** and **Export** save a layout as a JSON file.

### Sensors on Windows

On Windows, RustyKanali reads the sensors from [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor). RustyKanali does not ship it. Install it once:

1. Download the latest release from [LibreHardwareMonitor releases](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases), extract it and run `LibreHardwareMonitor.exe` as administrator.
2. Select **Options → Remote Web Server → Run**. The default port is 8085. To change it, select **Options → Remote Web Server → Port**.
3. To keep the sensors available after a restart, turn on **Options → Run On Windows Startup** and **Options → Start Minimized**.
4. In RustyKanali, open **System info**, select empty canvas and find **Sensor address** in the **Layout** section. The default is `http://127.0.0.1:8085/data.json`. If you changed the port, enter the new one, for example `http://127.0.0.1:8785/data.json`, and select **Test**.

The address must point to this PC (`localhost` or a loopback address such as `127.0.0.1`). RustyKanali reads the web server on this PC only, so LibreHardwareMonitor needs no firewall access from other PCs. If the page shows that no sensors are available, check that LibreHardwareMonitor runs and that its web server is on.

The CPU temperature needs the [PawnIO](https://pawnio.eu) driver, which current LibreHardwareMonitor versions use. If **CPU temperature** has no value, install PawnIO and restart LibreHardwareMonitor.

### Sensors on Linux

On Linux, RustyKanali reads the sensors itself, without root: hwmon and thermal zones for temperatures, fans and power, `/proc` for load and memory, amdgpu sysfs for AMD graphics. NVIDIA graphics need the NVML library (`libnvidia-ml.so.1`) that the proprietary NVIDIA driver installs. Run `sensors-detect` from `lm-sensors` if a CPU temperature is missing.

## The tray icon

When you close the window, RustyKanali stays in the notification area (system tray) and playback continues. The tray menu opens the window, sets the brightness, plays recent media and quits the app. Launching RustyKanali again while it runs opens the existing window. To quit when you close the window, turn off **Settings → General → Keep running in the tray when closed**.

On Linux, the tray icon needs a desktop with StatusNotifierItem support. KDE Plasma, Cinnamon, Xfce and Ubuntu's GNOME show it. On Fedora's GNOME, install the AppIndicator extension (`gnome-shell-extension-appindicator`). Without a tray, closing the window quits the app. Wayland does not let apps hide their windows, so the window is minimized instead.

## Playback in the background

Playback that the app starts stops when the app quits and resumes the saved selection when it opens again. If the USB connection drops, the top bar shows that the app is reconnecting.

To keep the display playing after you quit the app or restart the PC, use the optional background service. It takes over the saved display selection and playback. If you stop or remove the service while the app is open, the app continues the same playback on its own. The service plays only on the displays it has verified, after it checks their layout and media catalog.

**Windows.** Select **Settings → Windows service → Install service**. The service runs the installed `RustyKanali.exe` under the LocalService account, so it needs the MSI installation. **Start service with Windows** starts it before sign-in and is on by default. Windows asks for administrator approval for every service change, also when you change the service's display while it is stopped. Windows restarts the service after an unexpected exit.

**Linux.** Select **Settings → System service → Enable service**. The package installs `rustykanali.service`, disabled. Enabling it starts the service now and at every boot. The service runs as the `rustykanali` system account and keeps its settings in `/var/lib/rustykanali`. Your desktop's polkit prompt asks for an administrator password for every service change. `systemctl status rustykanali` and `journalctl -u rustykanali` show its state and log. systemd restarts the service after an unexpected exit.

## Updates

**Settings → General → Automatic update checks** checks [GitHub Releases](https://github.com/NATroutter/RustyKanali/releases/latest) on launch and every 12 hours while the app is open. **Check now** checks at any time, even with automatic checks off. **Ignore** hides that version.

On Windows, **Install update** downloads the MSI for your PC, verifies its checksum, runs the installer and reopens RustyKanali. The installer stops the service, replaces the executable and starts the service again if it was running or set to start with Windows. The service keeps its startup setting and display.

On Linux, the app tells you about the new version and links to the release. Download the new package and install it as above. The package restarts a running service with the new version.

## Command line

Run `devices` to list connected TRYX models. The `inspect` and media commands use the profile of the connected display. On Linux the command is `rustykanali`.

```powershell
.\RustyKanali.exe probe
.\RustyKanali.exe devices
.\RustyKanali.exe inspect
.\RustyKanali.exe show "C:\Images\still.png"
.\RustyKanali.exe show "C:\Media\animation.gif" 120
.\RustyKanali.exe show "C:\Media\video.mp4" --keepalive
.\RustyKanali.exe stop
```

```sh
rustykanali devices
rustykanali show ~/Videos/loop.mp4 --keepalive
rustykanali stop
```

| Command | Purpose |
| --- | --- |
| `probe` | Count candidate TRYX USB printer interfaces without opening them. |
| `devices` | List candidate display models and their capabilities by USB ID. |
| `inspect` | Verify a TRYX display and read its device information and media catalog. |
| `show PATH [SECONDS\|--keepalive]` | Prepare and apply media. Optionally keep the connection open for 1 to 3600 seconds or until stopped. |
| `show-image PATH [SECONDS [PAUSE_SECONDS]\|--keepalive]` | Apply a still image. An optional second duration keeps the USB connection open after Ping stops, for a receive-only diagnostic. |
| `stop` | End background playback and clear the service's saved startup playback. |

`show` accepts PNG, JPEG, BMP, GIF, MP4, MOV, MKV, WebM and AVI. It fits media to the display's resolution and encodes video-only H.264. PANORAMA-family displays use raw H.264 at 30 fps and one-minute clips for still images. STAGE, HOLO and TURRIS use an MXHD header and single-frame stills. Each encoded file must be under 64 MiB.

Exit codes are `0` for success, `1` for an operation failure and `2` for invalid arguments.

## Files and logs

| | Windows | Linux |
| --- | --- | --- |
| Settings, media cache and logs | `%LOCALAPPDATA%\RustyKanali` | `~/.local/share/rustykanali` (or `$XDG_DATA_HOME/rustykanali`) |
| Service settings and logs | LocalService profile and registry | `/var/lib/rustykanali` |
| FFmpeg download | `%LOCALAPPDATA%\RustyKanali\FFmpeg` | Not used. Install FFmpeg with your package manager. |

## Build from source

### Build on Windows

Install the stable Rust MSVC toolchain and the MSVC C++ build tools with a Windows SDK. Run the commands from the **x64 Native Tools Command Prompt for VS 2022** or a shell configured with `vcvars64.bat`.

```powershell
git clone https://github.com/NATroutter/RustyKanali.git
cd RustyKanali
cargo build --locked --release
```

The desktop app, command line and Windows service are all in `target\release\RustyKanali.exe`.

To build the installer, install the [.NET SDK](https://dotnet.microsoft.com/download) and run the script below. It restores [WiX Toolset](https://wixtoolset.org/) v7 as a local .NET tool and writes the MSI to `target\installer`. The script accepts the WiX Toolset EULA for the build. Review the [Open Source Maintenance Fee](https://wixtoolset.org/osmf/) terms before you run it. For an ARM64 installer, add `-Arch arm64`. That cross-compiles to `aarch64-pc-windows-msvc` and needs the MSVC ARM64 build tools and `rustup target add aarch64-pc-windows-msvc`.

```powershell
.\installer\build.ps1
```

### Build on Linux

Install Rust 1.89 or newer (from [rustup](https://rustup.rs/) or your distribution) and a C compiler (`gcc`). No other development libraries are needed, because the app loads the Wayland and X11 libraries at runtime.

```sh
git clone https://github.com/NATroutter/RustyKanali.git
cd RustyKanali
cargo build --locked --release
```

The executable is `target/release/RustyKanali`. A build that runs outside the package can play media, but it cannot enable the system service, and it needs the udev rule from `packaging/linux/70-rustykanali.rules` to open the display. To build the packages:

```sh
cargo install --locked cargo-deb cargo-generate-rpm
cargo deb --no-build
cargo generate-rpm
```

The packages are written to `target/debian` and `target/generate-rpm`. Release packages are built on Debian 12, so they need glibc 2.35 or newer.

### Checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The release workflow builds and tests `main` and pull requests on Windows and Linux, for x64 and ARM64. A version tag creates a draft GitHub release with the MSI installers, portable executables, `.deb` and `.rpm` packages and SHA-256 checksums.

## Reporting an issue

For a connection or playback problem, include the app version from **About**, your operating system, the model and USB ID from **Settings → Display devices**, the firmware version if shown and the error text. Attach the log files if you can. [Open a GitHub issue](https://github.com/NATroutter/RustyKanali/issues/new).

If Windows reports a USB descriptor failure (Code 43), it sees a device on the port but cannot identify it. Shut down the PC, switch off the power supply, then restore power and check **Settings → Display devices** again. RustyKanali keeps a USB read pending during playback to reduce the idle-link drops reported for these displays ([Panorama USB disconnect investigation](https://github.com/DXVSI/Tryx-Linux-GUI/issues/28)).

On Linux, if the app reports that it has no permission to use the display, check that the package is installed, then reconnect the display.

<details>
<summary>PANORAMA SE (391A:1021) hardware verification</summary>

On 6 December 2026, the Windows `usbprint.sys` driver discovered a PASE device with firmware `v2.0.6.20260713` and device app `v2.0.4.20260804`. A generated color-bar image was uploaded, matched in FileList at 153,844 bytes, and verified through configuration readback. The color bars remained visible during a 120-second Ping run and the display later went black after the process stopped.

A GIF uploaded through the desktop and an MP4 uploaded through the CLI passed FileList and configuration verification. Visual playback of those files and the result of a separate receive-only diagnostic are pending on-screen confirmation.

</details>

## Credits

RustyKanali is an independent implementation by [NATroutter](https://github.com/NATroutter). It uses [FFmpeg](https://ffmpeg.org/) to prepare media and the [TRYX Linux GUI wire schema](https://github.com/DXVSI/Tryx-Linux-GUI/tree/production/protocol/wire-v1) as a USB protocol reference. On Windows, System info reads sensors from [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor). The licenses of the fonts and libraries built into RustyKanali are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
