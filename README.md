# Harbor - Local Share - Windows

Send files and folders between a Windows PC and your Android phones and tablets over your
own Wi-Fi. Pair a device once; after that, files simply arrive. No account, no cloud, no
questions.

<p align="center">
  <img src="docs/home.png" width="32%" alt="The Harbor window: a paired phone, a drop area, and the list of recent transfers">
  <img src="docs/devices.png" width="32%" alt="Two paired devices and the All devices choice">
  <img src="docs/dark.png" width="32%" alt="The same window in dark mode">
</p>

This is the Windows app. It works together with
[Harbor for Android](https://github.com/re603/harbor-android).

## Install

1. Open the [latest release](https://github.com/re603/harbor-windows/releases/latest) and
   download the file ending in `-setup.exe`.
2. Run it. Harbor installs for your Windows account only, so it does not ask for
   administrator rights.
3. Install [Harbor for Android](https://github.com/re603/harbor-android) on your phone or
   tablet.

Needs Windows 10 or 11 (tested on Windows 11).

**Windows may warn you about the installer.** It is not code-signed, so SmartScreen can
show "Windows protected your PC". Choose **More info**, then **Run anyway**.

## Pair once

<p align="center">
  <img src="docs/pair.png" width="36%" alt="The welcome screen with a phone that is ready to pair">
</p>

Put the PC and the phone on the same network and open Harbor on both. The phone shows up
in the Harbor window: click **Pair**, then tap **Accept** on the phone. You can also start
from the phone and click Accept on the PC.

That is the only time anything asks. From then on, files from a paired device arrive
without a question, and a device that is not paired cannot send anything.

## Send

<p align="center">
  <img src="docs/drop.png" width="36%" alt="Files being dragged onto the Harbor window">
</p>

- **Drop** files or folders on the window.
- **Paste** with Ctrl+V what you copied in Explorer.
- **Choose** files or a folder in a dialog.
- **Right-click** any file → *Send to* → *Harbor - \<your phone\>*.

With several devices paired, pick the one to send to, or "All devices". If a device is
not connected right now, the send waits and goes as soon as it is back.

## Receive

Received files go to your Downloads folder (changeable in Settings). Harbor sits in the
system tray and starts with Windows, so there is nothing to open first.

## Good to know

- **No firewall question.** The PC only makes outgoing connections, so Windows never asks
  to open a port.
- **Private.** Everything stays on your network and is encrypted between the two devices.
- **Light.** The window only exists while it is open; closed to the tray, Harbor uses a few
  megabytes of memory.

## Building

Requirements: Rust (stable, MSVC toolchain) and the WebView2 runtime (part of Windows 11).

    cargo build --release

The program is `target\release\harbor.exe`. To also build the installer (needs Node.js):

    powershell -ExecutionPolicy Bypass -File build-installer.ps1

The script runs `npx @tauri-apps/cli@2 build` and keeps the folder names of the build
machine out of the program. The installer lands in `target\release\bundle\nsis`.

## How it is put together

- `src/proto.rs` — the wire format: pairing, session handshake, encrypted records.
- `src/engine.rs` — finding phones, the link to each one, sending and receiving.
- `src/store.rs` — settings and history (JSON files in `%APPDATA%\Harbor`).
- `src/win.rs` — start with Windows, the *Send to* menu, notifications.
- `src/main.rs` — tray icon, window, and the commands the window calls.
- `ui/` — the window itself (plain HTML, CSS and JavaScript). Opened in a browser,
  `ui/index.html` shows the window with sample data (`?mock=home`, `?mock=all`, ...).

## Protocol in short

The phone listens (UDP and TCP port 45892); the PC finds it with a broadcast and connects.
Pairing is confirmed on the phone and creates a shared secret from a one-time P-256 key
exchange. Every later connection is authenticated with that secret, adds a fresh P-256
exchange, and encrypts everything with AES-256-GCM.

## License

Harbor is released under the [MIT license](LICENSE): you are free to use, change and
share it, also commercially, as long as you keep the copyright notice and the license text
with it. It comes without any warranty.
