# Harbor - Local Share - Windows

Send files and folders between your Windows PC and your Android phones and tablets, over
your own Wi-Fi. Pair a device once; after that, files simply arrive. No account, no cloud,
no questions.

<p align="center">
  <img src="docs/home.png" width="32%" alt="The Harbor window: a paired phone, a drop area, and the list of recent transfers">
  <img src="docs/devices.png" width="32%" alt="Two paired devices and the All devices choice">
  <img src="docs/dark.png" width="32%" alt="The same window in dark mode">
</p>

This is the Windows app. You also need
[Harbor for Android](https://github.com/re603/harbor-android) on your phone or tablet.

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

## Pair your phone, once

<p align="center">
  <img src="docs/pair.png" width="36%" alt="The welcome screen with a phone that is ready to pair">
</p>

1. Connect the PC and the phone to the same network and open Harbor on both.
2. Your phone appears in the Harbor window. Click **Pair**.
3. Tap **Accept** on the phone.

You can also start on the phone and click Accept on the PC. Either way, this is the only
time anything asks. From now on files from that phone arrive on their own, and a device
you have not paired cannot send you anything.

## Send files

<p align="center">
  <img src="docs/drop.png" width="36%" alt="Files being dragged onto the Harbor window">
</p>

Use whichever is closest to hand:

- **Drag** files or folders onto the Harbor window.
- **Paste** with Ctrl+V what you copied in Explorer.
- **Choose** files or a folder with the buttons in the window.
- **Right-click** a file in Explorer, then *Send to* → *Harbor - \<your phone\>*.

If you paired more than one device, pick the one to send to, or pick **All devices** to
send to every one at once. If a device is switched off or away right now, the files wait
and go as soon as it is back.

## Receive files

There is nothing to do. Files you send from your phone land in your **Downloads** folder,
and the Recent list in the window shows what arrived. You can choose another folder in
Settings.

## Good to know

- **Always ready.** Harbor sits in the system tray and starts with Windows, so you never
  have to open it first. You can turn that off in Settings.
- **Private.** Your files travel directly between your devices and are encrypted on the
  way. Nothing goes through the internet or a server.
- **No firewall question.** Windows never asks you to allow anything.
- **Light.** While the window is closed, Harbor uses only a few megabytes of memory.

## If your phone does not show up

- Make sure both devices are on the same network. Guest Wi-Fi often keeps devices apart
  from each other, and Harbor cannot work there.
- Open Harbor on both devices. A freshly installed app has to be started once before
  other devices can find it.

## License

Harbor is released under the [MIT license](LICENSE): you are free to use, change and
share it, also commercially, as long as you keep the copyright notice and the license text
with it. It comes without any warranty.
