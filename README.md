<p align="center"><img src="docs/branding/app-icon.png" width="128" height="128" alt="Win RDP app logo"></p>

# Win RDP

**Built for speed. Designed for Linux.**

Connect to Windows with a Rust-powered remote desktop client built on IronRDP.
Win RDP brings experimental reliable UDP v1, v2, and v3 transport support,
automatic TCP fallback, and Windows’ graphics pipeline to a native session window,
with clipboard, audio, microphone, and printer redirection.
You can also [connect from Windows to a Zorin or Debian desktop](#connect-from-windows-to-zorin-or-debian) with the built-in Windows client.

[Website](https://winrdp.app) · [Releases](https://github.com/AKolenda/winrdp/releases)

Early development: check the release notes for tested platforms and known limitations.

## What is different about it

UDP v1, v2, and v3, powered by Rust. Win RDP’s IronRDP fork implements
experimental reliable UDP transport support alongside TCP:

| Label in the app | Protocol | Spec |
|---|---|---|
| UDP v1 | RDP-UDP, version 1 | [MS-RDPEUDP] |
| UDP v2 | RDP-UDP, version 2 | [MS-RDPEUDP] |
| UDP v3 | RDP-UDP2 | [MS-RDPEUDP2] |
| TCP | plain RDP | [MS-RDPBCGR] |

The launcher offers version 2 first, the version used in the recorded live Windows
tests, and falls back to TCP automatically when UDP cannot be established.
Version 3 uses RDP-UDP2; its implementation still needs live-host validation.
Graphics ([MS-RDPEGFX]) are moved onto the UDP tunnel with a Soft-Sync, so frames
ride the reliable-UDP path with its own retransmit and ACK-vector machinery.

Win RDP pins [a fork](https://github.com/AKolenda/ironrdp-winrdp) of
[IronRDP](https://github.com/Devolutions/IronRDP). The launcher offers a
512-packet receive window on UDP v1 and v2. The client can repeat lost
acknowledgments without delivering duplicate data to the session. If the UDP
handshake goes unanswered, the client continues over TCP.

### Resize and input measurements

On native Wayland, the first frame rendered by a controlled local RDP server
after a resize appeared in a median 46 ms, down from 268 ms across 25 paired
runs with the compatible package. While typing during a second resize, the
median fell from 254 to 52 ms. A separate 25-pair test of an earlier build
measured 61 ms and 56 ms for those two resizes.

In three paired runs per Windows desktop, the median time to the remote graphics
reset fell from 206 to 56 ms locally and from 379 to 229 ms over the long-distance
link. A scaled preview filled the newly exposed area in 25–31 ms. Applications
can continue repainting after the reset. The desktop first became visible in
2.11 seconds locally and 3.22 seconds over the long-distance link, down from
2.99 and 6.05 seconds in the same comparison.
See [measurements and limitations](docs/PERFORMANCE.md) for startup, CPU use,
keyboard latency and packet recovery.

### Measured on a clean LAN

A local Windows test host, 1280x720, Task Manager open, 60 s per run, 2026-09-07:

| | UDP v2 | TCP |
|---|---|---|
| frames decoded | 426 | 449 |
| mean fps while the screen changes | 20.3 | 21.3 |
| peak fps | 31.5 | 34.8 |
| decode time per frame | 3.9 ms | 4.1 ms |
| tunnel retransmits / reorders | 1 / 0 | n/a |

On a clean LAN the two are at parity: frame rate is bounded by how often the remote
screen changes, not by the transport. The UDP transport targets lossy and
high-latency links; a performance advantage on those networks has not yet been
established by these measurements. To compare on your own network, run the session binary
with `IRONRDP_UDP=1 IRONRDP_UDP_OFFER=2` and with `IRONRDP_UDP=0`. Keep
`IRONRDP_EGFX=1 IRONRDP_LOG=info,ironrdp_perf=debug` on both runs and check
the transport in the `session perf` lines. A standalone UDP session otherwise
offers version 3 first. The hosts in this LAN comparison did not answer that
offer and fell back to TCP. The launcher defaults to version 2.

Memory, CPU, resize and keypress timings, with a comparison against Remmina, are in
[docs/PERFORMANCE.md](docs/PERFORMANCE.md).

## The launcher

Use **Quick connect** to type a computer name or address, or pick a recent computer.
**Show options** adjusts the connection before you open it. **Browse** lets you search
saved computers and switch to open desktops. Every desktop opens in its own window.

Passwords are saved only when you tick **Remember this password**, and then in the
desktop's keyring (GNOME Keyring or KWallet, through the Secret Service), never in Win
RDP's files. The keyring changes only after the desktop connects. A refused
sign-in leaves the existing entry in place and pauses automatic sign-in for that
account until you replace the password or restart the launcher. Choose **Forget**
under **Edit** to remove it.

Remembered passwords are bound to the computer's address and account. Passwords
saved by older versions without that binding require one fresh sign-in; select
**Remember this password** again to save them in the new format.

**Settings → Software updates** checks GitHub once a day when the launcher opens.
You can turn off automatic checks or check manually. With the official amd64 Debian
package, close open desktops, choose **Install**, approve the system prompt and restart
Win RDP to use the new version.

### Signing in

The launcher requires Network Level Authentication (NLA) and checks the
computer's TLS certificate. It sends the password to the session through
a private pipe. A Windows host configured for legacy graphical sign-in
only will need NLA enabled.

If the certificate cannot be verified, the session window shows the computer
and a SHA-256 fingerprint. Check it with the computer's administrator before
choosing **Trust**. **Cancel** closes the connection. If a saved exception
changes, compare the old and new fingerprints before choosing **Replace**.
The launcher stores approved exceptions per address and port under
`$XDG_CONFIG_HOME/io.winrdp.Next/certificates`, normally
`~/.config/io.winrdp.Next/certificates`.

### Session window

![A session window titled Office PC - Win RDP (UDP v2) showing a Windows 11 desktop](docs/screenshots/session-window.png)

- Windows 11 style connection bar in full screen: pin, restore, close, transport label.
- Dragging an edge shows a scaled preview while Windows switches to the new size.
  Pointer input follows the preview. For a permanent desktop size, choose a fixed
  resolution in the connection options. The window then scales the desktop to fit.
  If the server declines a single-monitor resize, the client keeps the session
  open and fits the existing desktop to the window.
- Press [Ctrl+Alt+End](https://learn.microsoft.com/en-us/windows/win32/termserv/terminal-services-shortcut-keys)
  with the left Alt key for Windows Security in the remote session. AltGr keeps
  its normal behavior.
- At connection time the client reads the active X11 keyboard group. On
  Wayland it checks `XKB_DEFAULT_LAYOUT` first, then the GNOME or Zorin input
  source. To choose a Windows keyboard
  layout explicitly, set `WINRDP_KEYBOARD_LAYOUT` or use `--keyboard-layout`
  with a hexadecimal identifier such as `0000041A` for Croatian.
- After an unexpected network interruption the session keeps trying to reconnect for up
  to five minutes if Windows supplied a reconnect cookie. It stops at once if the sign-in
  is refused or Windows ended the session. Input pauses during recovery. Press Escape or
  close the window to cancel. Set `WINRDP_AUTO_RECONNECT=0` to turn this off.
- Disconnecting leaves your work signed in on Windows. If the computer stops
  responding, the window closes locally two seconds after you confirm.
- Clipboard sharing supports text and images on X11 and Wayland; enable it per computer.
  Desktop clipboard integration and Windows policy can affect availability.
- Microphone redirection ([MS-RDPEAI]) and a redirected printer ([MS-RDPEPC]) are per
  computer, under Edit. Print jobs go to the local default printer through CUPS, or to
  `~/Downloads` as PostScript when there is no printer.

### Sound and microphone

Choose a speaker, headset or microphone under **Settings → Session audio**. Device
choices apply the next time you connect. Use **Refresh devices** after plugging in a device.
Enable sound or microphone sharing separately in **Edit** for each computer.
Selecting a microphone leaves sharing off until you enable it.

By default Windows gets the speaker and microphone you selected, for the
directions you enabled. To let a compatible server choose between several
devices, use **Let Windows use any speaker or microphone** in the computer’s
options. The label lists only the directions you enabled. If you turn on
another direction later, choose the option again to share all its devices.
Leave it off to keep using just your chosen headset. Windows cannot change
the default devices on your computer.

The client can convert between the microphone’s native format and the one
Windows requests. For example, a 48 kHz stereo device can send 16 kHz mono
and switch back to stereo during a call without reopening the microphone.

The playback buffer starts at **Low delay (50 ms)**. If audio breaks up, try
**Balanced (100 ms)** or **Extra buffering (200 ms)**. The buffer is only one part
of the delay between a remote sound and your speakers.

Windows needs to allow audio recording redirection. The remote application must
also open the microphone. For the session command line, use `--microphone` to
share an input, `--audio-input-device` or `--audio-output-device` to select
devices, and `--audio-latency-ms` to set a playback buffer between 20 and 2,000 ms.
Use `--multiple-audio-devices` to offer multiple devices. Include
`--microphone` to offer microphones, even if a connection file enables recording.

## Build

See [BUILDING.md](BUILDING.md) for prerequisites. Then:

```sh
cargo xtask deb
sudo apt install ./dist/winrdp-next_0.11.0_amd64.deb
```

The package installs `winrdp-next` (the launcher) and `winrdp-session` (one process per
desktop) and leaves any other RDP client on the machine alone.

## Layout of the repository

| Path | What it is |
|---|---|
| `launcher/` | `winrdp-next`, the launcher window (iced): saved computers, settings, and one session process per desktop. |
| `session/` | `winrdp-session`, the IronRDP-based session window. |
| `third_party/ironrdp/` | The IronRDP fork with RDP-UDP, the Linux clipboard backend, and the printer backend. |
| `third_party/iced_tiny_skia/` | iced's software renderer with faster repainting, for the launcher. |
| `website/` | Static release website; download links go to GitHub Releases. |

## Connect from Windows to Zorin or Debian

On a GNOME Wayland desktop, **Share this PC** sets up the built-in GNOME Remote
Desktop service. One person at the Linux machine must choose to turn on sharing.
Opening Win RDP leaves incoming connections off on a new installation.

1. On Linux, open **Share this PC** and turn on **Share this desktop**.
   Leave the sharing password blank to generate one. Win RDP keeps an existing
   GNOME sharing sign-in and its remote-control setting.
2. Select **Save .rdp** to put a shortcut in Downloads, or **Copy address**.
   **Show sign-in** reveals the username, password and available certificate
   fingerprint. The password hides when the window loses focus or after 30 seconds.
3. On Windows, open the shortcut or press **Win+R**, type `mstsc` and enter the
   address exactly as shown. Use the sharing sign-in. Check any certificate
   warning against the fingerprint on Linux before trusting the connection.

You can close Win RDP. GNOME runs the sharing service at sign-in. Keep the
computer awake and the desktop signed in and unlocked. Use **Allow remote
control** to switch between viewing and interacting. Turn off **Share this
desktop** to stop sharing that session.

The default shortcut contains only the address. On supported desktops, select
**Request a microphone in the next .rdp file** before saving to add
[Windows microphone redirection](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties#audiocapturemode).
It applies to that file alone. Windows and the server decide which devices can
be used. Neither shortcut stores a password. Send the sign-in separately.

### Which connection to use

| Option | What Windows reaches |
| --- | --- |
| [Share this desktop](https://help.gnome.org/gnome-help/sharing-desktop.html) | The current user's screen. Mirroring requires a display. Debian also offers a virtual monitor in that session. |
| [Remote Login](https://help.gnome.org/gnome-help/remote-login.html) | The GNOME sign-in screen after boot, lock or sign-out. Enable this separately with administrator approval. Use the Remote Login credentials first, then sign in to Linux. Continuing can end an existing session. Save any open work first. |

Remote Login normally takes port 3389. Desktop sharing may move to another
port such as 3390. Refresh and save a new shortcut after changing modes or
networks. Win RDP uses the listening port that GNOME reports. Neither switch
turns off the other service.

For regular access to your own open desktop, leave **Remote Login** off.
GNOME can keep the sharing port open while the screen is locked, then
close the connection before showing a picture. For access after a restart
or when the screen locks, enable **Remote Login** once on Linux and approve
the system prompt. Save its shortcut separately. This opens the sign-in
screen and does not unlock a local session.
Use **Show sign-in** for that service. The two passwords can be different.
The Debian package [orders Remote Login after GDM](BUILDING.md#desktop-sharing)
at the next boot to help GNOME hand the connection to the sign-in screen.
Installation leaves both services in their existing state.
If the connection closes while GNOME is starting the sign-in screen, give
it a moment to finish starting and reconnect.

- **Zorin 18** uses mirroring. Disconnecting a resized virtual monitor ended the
  local GNOME session in a Zorin 18.2 test. If a virtual monitor was already
  configured, save your work and select **Switch to mirroring** before connecting.
- **Debian 12** with GNOME Remote Desktop 43 supports desktop sharing and
  playback. It lacks the system Remote Login and microphone paths tested on
  Zorin 18.2 and Debian 13.
- Use a trusted LAN or VPN with a route to the Linux computer. If you see
  **LAN or VPN address**, choose the network that Windows can reach before
  copying the address or saving a shortcut. This only changes the destination
  shown in Win RDP. It does not limit which networks the GNOME service listens
  on. Win RDP leaves firewall and router settings alone.
  Hosting uses GNOME's TCP listener. Outgoing IronRDP transport settings apply
  to sessions you start from Linux.
- If sharing is unavailable, check that GNOME Remote Desktop, a working login
  keyring and a GNOME or Zorin graphical session are present. Unlock the keyring
  before trying again. See [host dependencies](BUILDING.md#desktop-sharing).

[MS-RDPEUDP]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeudp/
[MS-RDPEUDP2]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeudp2/
[MS-RDPBCGR]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/
[MS-RDPEGFX]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/
[MS-RDPEAI]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpeai/
[MS-RDPEPC]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpepc/
