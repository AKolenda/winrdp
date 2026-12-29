# Win RDP 0.11.0

- **Paste without freezing.** Copy a large picture or a long text on Linux and paste
  it into Windows, and you can keep typing while it is sent. Before, keys, picture and
  sound all waited until it was done. Pictures also travel as PNG where the Windows
  program accepts it, which is much quicker on a slow connection.
- **Sessions survive network drops.** After a short Wi-Fi outage, a sleeping laptop or
  a restarted server, Win RDP keeps trying to reconnect for up to five minutes, if
  Windows allows it. It stops at once when the sign-in is refused, the certificate
  changed, or someone else took over the session.
- **No more wait when UDP is blocked.** On networks that silently drop UDP, the desktop
  now appears about four seconds sooner. A computer with several addresses also
  connects quickly when the first one does not answer.
- **Typing stays quick during heavy graphics.** The picture is decoded separately from
  your keyboard and mouse. This matters most for video and scrolling on a 4K desktop
  without hardware decoding.
- **Less work and memory.** A minimized session, or one on another workspace, pauses
  its picture instead of decoding it unseen. Full-screen repaints take less processor
  time, and memory is given back when a 4K desktop becomes a small window.
- **Smoother launcher.** Scrolling in a maximized window no longer stutters, and the
  launcher rests while a desktop is open.
- **Faster pastes from Windows into X11 apps**, and fewer wake-ups while idle.

**Using the official amd64 Debian package for 0.9.0 or later?** Open **Settings →
Software updates → Check for updates**. Close open desktops, choose **Install**,
approve the system prompt, then restart Win RDP.

To install or upgrade manually on a supported amd64 Zorin OS, Debian or Ubuntu
system, download the attached Debian package and run
`sudo apt install ./winrdp-next_0.11.0_amd64.deb` in the download folder.

## Known limits

- These changes were tested and measured with a local RDP server and with recorded
  Windows sessions, not with a live Windows computer.
- Win RDP now offers a larger receive window for UDP on long-distance connections. It
  only helps if Windows makes use of it, which has not been confirmed.
- When you come back to a session that was paused in the background, the last picture
  shows at once and the current one follows a moment later, about a second on a
  long-distance connection.
- An X11 window that is only covered by another one keeps running as before on
  desktops with a compositor.
- On a very bad connection, with about a third of all packets lost, the longest freeze
  can be somewhat longer than before, because Win RDP then reconnects sooner. With 15%
  loss or less there was no difference.
- Text over about 1 MB copied with `xclip` does not reach Windows.
- H.264 video has not been confirmed with a Windows computer. If video looks wrong,
  start Win RDP from a terminal with `WINRDP_H264=0 winrdp-next` to turn H.264 off.
- Decoding on the graphics card was tested on Intel only. NVIDIA's own driver has no
  VA-API support, so H.264 is decoded on the processor there.
- Debian 12 with GNOME Remote Desktop 43 offers desktop sharing and playback, but
  not Remote Login or the microphone.

# Win RDP 0.10.0

- **Smoother video.** Win RDP now accepts H.264 video from Windows, including the
  sharper AVC444 format. It decodes and draws on the graphics card where the driver
  allows, and on the processor otherwise.
- **Faster resizing.** Drag a window edge and the desktop scales right away, then
  sharpens when Windows switches to the new size. Typing stays responsive during
  the change.
- **Steadier sound.** Playback adds a little buffering when sound arrives unevenly,
  so it should cut out less. Win RDP also asks Windows for high-quality sound.
- **Choose your audio devices.** Pick speakers, a microphone and the playback delay
  in **Settings → Session audio**. Microphone sharing stays off until you turn it on
  for a computer.
- **Reconnecting.** After a network interruption, a session can reconnect once
  without asking you to sign in again, if Windows allows it.
- **Connect from Windows to this PC.** On a GNOME Wayland desktop, open **Share this
  PC** and turn on **Share this desktop**, then save the `.rdp` shortcut for Windows.
  **Remote Login** is a separate option that works after a restart. It can end a
  session that is already open, so save your work first. Installing the update
  leaves your sharing and firewall settings as they are.

**Using the official amd64 Debian package for 0.9.0 or later?** Open **Settings →
Software updates → Check for updates**. Close open desktops, choose **Install**,
approve the system prompt, then restart Win RDP.

To install or upgrade manually on a supported amd64 Zorin OS, Debian or Ubuntu
system, download the attached Debian package and run
`sudo apt install ./winrdp-next_0.10.0_amd64.deb` in the download folder.

## Known limits

- H.264 video and the new sound buffering were tested with a local RDP server and
  test clips, not with a Windows computer. If video looks wrong, start Win RDP from a
  terminal with `WINRDP_H264=0 winrdp-next` to turn H.264 off.
- Decoding on the graphics card was tested on Intel only. NVIDIA's own driver has no
  VA-API support, so H.264 is decoded on the processor there.
- On one NVIDIA computer, a session could not open the graphics card and drew in
  software instead. The next session used the card normally. The cause is unknown.
- Debian 12 with GNOME Remote Desktop 43 offers desktop sharing and playback, but
  not Remote Login or the microphone.

# Win RDP 0.10.0-rc.3

**Third release candidate for Zorin OS, Debian and Ubuntu on amd64.** Download
`winrdp-next_0.10.0-rc.3_amd64.deb` from the assets below. Close Win RDP and
its session windows, then run these commands in the download folder.

```sh
sudo apt install ./winrdp-next_0.10.0-rc.3_amd64.deb
winrdp-next --version
```

APT shows `0.10.0~rc.3`. The launcher reports `0.10.0-rc.3`. The stable
updater skips this test build.

## Changes since 0.10.0-rc.2

- Sharper AVC444 video stays on the graphics card when the server changes the
  stream's settings partway through a picture. Before, decoding failed and the
  rest of the session was decoded on the processor.
- When part of a picture fails to decode, Win RDP waits for the graphics card to
  finish with it before using that memory again.

## Known limits

- These changes were tested with H.264 clips on Intel graphics. H.264 video and
  the playback change in 0.10.0-rc.2 have not been confirmed with a Windows
  computer yet.
- Hardware decoding has not been tested on AMD graphics. NVIDIA's own driver has
  no VA-API support, so H.264 is decoded on the processor there.
- On one NVIDIA computer, a session could not open the graphics card and used
  software drawing. The next session used the card normally. The cause is unknown.

# Win RDP 0.10.0-rc.2

**Second release candidate for Zorin OS, Debian and Ubuntu on amd64.** Download
`winrdp-next_0.10.0-rc.2_amd64.deb` from the assets below. Close Win RDP and
its session windows, then run these commands in the download folder.

```sh
sudo apt install ./winrdp-next_0.10.0-rc.2_amd64.deb
winrdp-next --version
```

APT shows `0.10.0~rc.2`. The launcher reports `0.10.0-rc.2`. The stable
updater skips this test build.

## Changes since 0.10.0-rc.1

- Win RDP now accepts H.264 video from the server, including the sharper AVC444
  format. It decodes on the graphics card through VA-API where a driver is
  available, and on the processor otherwise.
- The session window is drawn on the graphics card. Video decoded there stays
  there instead of being copied through memory. Win RDP goes back to software
  drawing if the graphics card can't be used.
- Playback waits a little longer when sound arrives unevenly, so it should cut out
  less. Win RDP also asks the server for high-quality sound by default.

## Known limits

- These changes were tested with a local RDP server. H.264 video and the playback
  change have not been confirmed with a Windows computer yet.
- Hardware decoding was tested on Intel graphics only. NVIDIA's own driver has no
  VA-API support, so H.264 is decoded on the processor there.
- On one NVIDIA computer, a session could not open the graphics card and used
  software drawing. The next session used the card normally. The cause is unknown.

# Win RDP 0.10.0-rc.1

**Release candidate for Zorin OS and Debian on amd64.** Download
`winrdp-next_0.10.0-rc.1_amd64.deb` from the assets below. Close Win RDP and
its session windows, then run these commands in the download folder.

```sh
sudo apt install ./winrdp-next_0.10.0-rc.1_amd64.deb
winrdp-next --version
```

APT shows `0.10.0~rc.1`. The launcher reports `0.10.0-rc.1`. The stable
updater skips this test build.

## Try it on Wayland

- Resize a session while typing. The client draws a preview right away
  and applies the remote size as the server responds. Improvements include
  input scheduling, graphics decoding, UDP startup and reconnect handling.
- Select speakers, microphone and playback latency in **Settings → Session
  audio**. Microphone sharing is opt-in for each computer. Compatible servers
  can use multiple devices when allowed.
- To connect from Windows, open **Share this PC** on Linux and turn on
  **Share this desktop**. Choose **Save .rdp** and **Show sign-in**. On the
  same trusted LAN or VPN, open the file with Windows Remote Desktop Connection.
  The shortcut contains no password. Check the certificate fingerprint on
  Linux before accepting it. Win RDP can close while GNOME serves the desktop.

## Before testing incoming connections

GNOME Remote Desktop must be installed. Desktop sharing needs an unlocked
session and uses mirroring on Zorin 18. **Remote Login** is a separate,
administrator-approved sign-in screen that works after a reboot. It can end
an existing session. Save your work first. Enabling it can change the
desktop-sharing port, so save both shortcuts again.

Installation leaves sharing and firewall settings unchanged. It adds a
system-wide startup rule to start GNOME Remote Desktop after GDM when both
are scheduled. A connection just after boot may require a retry. Debian 12
with GNOME Remote Desktop 43 offers sharing and playback only.

The [performance measurements](https://github.com/AKolenda/winrdp/blob/v0.10.0-rc.1/docs/PERFORMANCE.md)
and [validation notes](https://github.com/AKolenda/winrdp/blob/v0.10.0-rc.1/docs/RELEASE-VALIDATION.md)
cover development builds of this engine. The exported shortcuts were
exercised with FreeRDP. Microsoft's Windows client and physical microphones
still need testing.

# Win RDP 0.9.1

- Drag any edge or corner to resize the launcher. Make it taller to see more PCs.
- Recent computers now lists all saved PCs, most recently used first. Scroll with
  the mouse wheel or drag the scrollbar to reach computers beyond the first five.
- In smaller windows, scroll through connection options, Settings, or the form
  for adding or editing a computer while the action buttons stay visible.

**Using the official amd64 Debian package for 0.9.0?** Open **Settings → Software
updates → Check for updates**. Close open desktops, choose **Install**, approve the
system prompt, then restart Win RDP.

To install or upgrade manually on a supported amd64 Debian or Ubuntu system,
download the attached Debian package and run `sudo apt install ./winrdp-next_0.9.1_amd64.deb`
in the download folder.

Launcher resizing and scrolling were verified on Wayland. Live Windows sessions
were not tested for this release.

# Win RDP 0.9.0

- Quick connect brings the computer field, recent computers and connection options
  into one window. Type to filter saved computers or use Browse to manage them and
  switch to open desktops.
- Win RDP checks GitHub for new releases once a day when you open it. Use
  **Settings → Software updates** to check manually or turn off automatic checks.
- The official amd64 Debian package can install future updates after you close your
  desktops and approve the system prompt. Win RDP checks the download size and
  SHA-256 digest, verifies the package details and offers to restart after installation.

**Upgrading from 0.8.4 or earlier?** Download the attached Debian package, open a
terminal in the download folder and run `sudo apt install ./winrdp-next_0.9.0_amd64.deb`
once to get the updater.

Live Windows connections and native Wayland were not tested for this release.

# Win RDP 0.8.4

- The IronRDP fork is rebased onto current upstream IronRDP again. Fixes upstream has
  merged since, for Windows 11 progressive graphics, the bitmap cache across a resize,
  an early drive-redirection logon, GNOME Remote Desktop's audio channel and the Linux
  clipboard, now come from upstream's code, and the fork keeps only its remaining changes.
- A resize the computer answers with a size other than the one asked for no longer ends
  in a reconnect after the timeout.
- Network probes that Windows sends while it reapplies the session after a resize no
  longer end the session.

This release was checked with the build, lint, test and notice checks, and the package
was installed with apt on clean Ubuntu 22.04 and 24.04 and Debian 12 and 13. It has not
been tested against a Windows PC or on native Wayland.

# Win RDP 0.8.3

- A remembered password belongs to the computer's address and account as well as the
  computer. Changing either asks for the password again instead of sending the old one
  elsewhere. Passwords remembered by earlier releases need one fresh sign-in and can still
  be forgotten.
- Keyring requests run one at a time in the background, so a slow or locked keyring no
  longer freezes the launcher, and a sign-in dialog closed early ignores the late reply.
- Desktop sharing passes its password to `grdctl` on standard input instead of the command
  line. Older `grdctl` versions refuse instead, and GNOME Settings sets the credentials.
  Sharing names and passwords need at least two characters, because `grdctl` reports
  shorter ones as empty.
- The launcher stops polling when no sessions are open.
- A fixed resolution scales the desktop outside the shared framebuffer lock, and repaints
  every pixel that filtering touches. Dimming behind a dialog repaints only changed areas.
- Keyboard and mouse input waits for a busy connection instead of being dropped, with
  pointer motion merged. Held keys and buttons are released when the session window loses
  focus or a dialog takes input, in the order they happened. A drag past the desktop edge
  continues until the button is released.

This release was checked with the build, lint, test and notice checks. The keyring code was
tested against an isolated GNOME Keyring. It has not been tested against a Windows PC or on
native Wayland.

# Win RDP 0.8.2

- The IronRDP fork is rebased onto current upstream IronRDP. Fixes this project
  contributed upstream (graphics and channels over the RDP-UDP tunnel, the RDP-UDP and
  graphics-pipeline options, printer redirection) now come from upstream's reviewed code,
  and the fork keeps only its remaining changes.
- The Linux clipboard uses the Wayland data-control protocol, falling back to X11, instead
  of the arboard crate. Clipboard data is copied only when the other side pastes.
- A session no longer ends with a PDU error a few seconds after login when Windows sends
  User Logged On before Client ID Confirm on the device redirection channel.
- Resizing the window on the graphics pipeline no longer reconnects the session, and the
  bitmap cache survives a graphics reset.
- RFX Progressive refinement streams from Windows that omit trailing zero data no longer
  end the session.

This release was checked with the build, lint, test and notice checks and an end-to-end
session against a local IronRDP server (connect, frames, resize, disconnect) under Xephyr.
It has not yet been tested against a Windows PC.

# Win RDP 0.8.1

- The launcher switches between the compact window and the full workspace from an arrows
  button at the top right, beside Settings in the compact window and beside Minimize in the
  full one. Settings still offers the same choice.
- Switching to the full layout on Wayland left a 480 × 600 window; each layout now opens
  a window of its own size.
- **Remember this password** in the sign-in dialog keeps the password in the desktop's
  keyring (GNOME Keyring or KWallet), never in Win RDP's files. A remembered password
  connects without asking. It is forgotten when Windows refuses it, when the computer's
  address or account changes, when the computer is removed, and from Forget in Edit.
- Each computer can keep a fixed **Resolution**, from 1280 × 720 to 3840 × 2160. The
  desktop then stays that size when the window is resized or full screen, scaled to fit
  with black bars, and the pointer is mapped through the same scaling. Match the window
  remains the default.
- A library without a fixed resolution is written as before, so 0.8.0 still reads it.
- A performance page compares memory, CPU, resize and keypress timings with Remmina:
  [PERFORMANCE.md](PERFORMANCE.md).

The fixed resolution was checked on a Windows 11 PC in a window and full screen under
Weston, and the keyring code against an isolated GNOME Keyring. GNOME Shell's own Wayland
session and KWallet were not tested.

# Win RDP 0.8.0

The launcher is now a native Rust window built with iced. The application and its
build tools no longer use Tauri, WebKitGTK, Qt or FreeRDP. Existing saved computers
and preferences carry over. The compact connection window and full library remain
available.

- Launcher state, connection options, computer editing, session management and views
  have separate modules. Shared option controls keep the two layouts consistent.
- Failed saves stop the connection flow and preserve the current selection and
  layout. Disabling printer sharing also clears an inherited printer setting.
- The session converts and copies changed screen regions instead of the full desktop.
  Pending updates accumulate until painted; buffer-age tracking restores old buffers
  and removed overlays. See [the measured comparison](FRAMEBUFFER-PERFORMANCE.md).
- Physical keyboard mappings fix numpad Enter, numpad divide and the Menu key.
- A requested disconnect accepts the server closing its transport as a clean
  shutdown; unsolicited closure and protocol errors still report failure.
- The window uses an owned display handle. Rendering failures are reported to the
  launcher instead of panicking.
- The IronRDP fork answers bandwidth and round-trip measurements during connection,
  active sessions and reactivation through one shared responder.
- Printer spool files use a private directory and restrictive permissions. Packet
  dumps and frequent UDP diagnostics require trace logging; old session logs expire.
- Build and release tasks use `cargo xtask`. `cargo xtask check` checks formatting,
  unused dependencies, Clippy, Rust documentation and tests. CI runs the same command.
- The package no longer depends on FFmpeg, ICU, OpenH264, uriparser, Qt or FreeRDP, which
  apt could not install outside Ubuntu 24.04. It is built on Ubuntu 22.04 and installs
  with apt on Ubuntu 22.04 and 24.04 and Debian 12 and 13; the release workflow checks
  each of them.

Validation and remaining limits are recorded in [RELEASE-VALIDATION.md](RELEASE-VALIDATION.md).
The maintainer connected this build to Windows before release. The rendering measurements
use a local synthetic TCP server, not a Windows benchmark. The launcher and session were
also run as native Wayland clients under Weston; GNOME Shell's Wayland session, live
Windows network-measurement behavior and redirected microphone/printer/audio still
require validation.
The iced launcher does not yet expose an accessibility tree for screen readers.

# Win RDP 0.7.7

Win RDP 0.7.7 fixes the package itself, three ways a session could go wrong without saying so, and completes the third-party licence notices.

Changes:
- The .deb no longer demands the system's Qt 6 and FreeRDP. It bundles its own, but the dependency scan resolved them against the build machine and pinned `qt6-base-abi (= 6.4.2)`, so the package refused to install on anything but Ubuntu 24.04 and pulled in about 100 MB it never used. Eight such dependencies are gone, and the eight X11 and Wayland libraries the session window opens at run time — which no dependency named before — are now declared.
- The session window's close button works while a connection is still being made. It used to send the shutdown signal that only an established session reads, so the X button, the window manager's close and the connection bar's X all did nothing until the attempt finished or timed out.
- Clicks land where you point them when the window and the remote desktop are different sizes. The frame is drawn corner to corner, but the pointer was being scaled, so every click was offset for as long as the two disagreed — a moment after each resize, and permanently on a host that refuses to resize.
- A computer that answers but fails the secure handshake no longer says "check that it is switched on".
- A session that cannot start at all — a bad address, an unusable setting — now says so. It used to exit silently and leave the launcher pointing at an empty log.
- A refused sign-in no longer re-points a Connect dialog you are already typing into at a different computer.
- A session that dies after connecting is reported instead of vanishing.
- "Last opened" is recorded when the computer actually answers, not when Connect is pressed, so a refused sign-in no longer claims the computer was opened.
- Resizing a session window too small for the disconnect dialog no longer freezes it behind a dialog that cannot be drawn.

Third-party notices: all 640 Rust dependencies now carry their upstream licence text. The nineteen crates that ship no licence file inside their crates.io archive were collected from each crate's own repository, pinned to the commit recorded in the published archive, and `tests/notice_checks.py` now verifies the inventory against the files on every CI run.

Also in this release: CI compiles and tests the session crate, lints it with clippy, builds and runs the engine core tests, builds the website and validates the AppStream and desktop metadata — none of which ran in any workflow before. The release check now covers the install commands, the download link and the release notes, not just the manifests.

Validation for this release is recorded in docs/RELEASE-VALIDATION.md, including a fresh RDP-UDP regression run against two Windows 11 hosts and 29 launcher checks in Chromium. Native Wayland clipboard, live image transfer, redirected audio/microphone/printer behaviour and clean-distribution installation still need broader validation. Please report the distribution, desktop session, and transport when filing an issue.
