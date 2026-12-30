# Release validation

## 0.11.0 post-release validation and fixes, 2026-12-30

This development build pins [IronRDP `1853a4e6`](https://github.com/AKolenda/ironrdp-winrdp/commit/1853a4e6c3537b4155be44e39e405a91bb213fa5)
(on `winrdp-0.11-real-fixes`) and un-vendors `iced_tiny_skia` back to crates.io `0.14.1`.
The measurements below were taken against two live Windows 10/11 desktops (a local link
around 19 ms RTT and a long-distance link around 191 ms RTT) from a Linux X11 host
(Intel Core Ultra 9 285K with Intel VA-API), separately from isolated decoder benchmarks
in [Performance](PERFORMANCE.md).

### Live Windows findings

- **Auto-reconnect fixed and verified live.** On released `0.11.0`, forcing a 6 s TCP+UDP
  blackout on the local Windows desktop exited immediately with code 76 (`UnexpectedEof`)
  and zero reconnect attempts because `ironrdp-connector` never mirrored
  `GeneralExtraFlags::AUTORECONNECT_SUPPORTED` in `ClientConfirmActive`, so Windows never
  issued a `ServerAutoReconnect` cookie. With `1853a4e6`, both live Windows desktops
  immediately sent `SaveSessionInfoPdu` with `AUTO_RECONNECT_COOKIE`, survived a forced
  TCP+UDP blackout (6 s locally, 5 s over the ~191 ms WAN link), automatically reconnected
  over reliable UDP v2 (1.5 s after link restoration locally), received a fresh cookie,
  resumed `ClearCodec` and `RfxProgressive` output, and exited cleanly (`rc=0`).
- **Patient active TCP timeouts restored.** Removed the 25 s `IMPATIENT` TCP timeout
  tightening on active connections that increased the worst 30%-packet-loss freezes in
  `0.11.0` (`55 → 69 s` TCP, `49 → 79 s` UDP); shortened 15 s timeouts remain active only
  while a reconnect attempt is establishing.
- **Blocked UDP connect speedup confirmed live.** With UDP silently dropped against the
  local Windows desktop, `0.10.0` took 4.19 s to connect (4,766 ms to first visible frame)
  versus 0.25 s (2,454 ms to first visible frame) on `0.11.0` (16.7× faster connect). On
  the ~191 ms WAN link without UDP blocking, connect time fell from 4.22 s to 1.89 s.
- **Full-screen animation CPU reduction confirmed live.** Streaming a full-screen 1080p
  high-entropy animation (~15.5 Mbps, ~23 MB over 12 s) from the local Windows desktop,
  default Windows 10/11 used `ClearCodec` for desktop UI and `WireToSurface2` (RemoteFX
  Progressive) for motion. Active session busy time dropped from 19.6% (peak 25.7%,
  4.5–7.4% conversion) on `0.10.0` to 13.0% (peak 16.7%, 0.0% conversion) on `0.11.0`
  (33.7% lower CPU). `ironrdp-egfx` now logs `codec="RfxProgressive"` on the first
  `WireToSurface2` frame.
- **Hidden-window pause confirmed live.** Minimizing the X11 session window on the local
  Windows desktop paused remote updates after ~1 s and resumed cleanly with a repaint on
  restore.
- **Dynamic UDP receive window removed.** Across all live local (~19 ms, up to 15.8 Mbps,
  20,813 datagrams) and WAN (~191 ms) Windows runs, `largest_receive_window` remained
  pinned at 512. The speculative dynamic growth code was reverted while keeping UDP
  receive-burst batching.
- **Start-menu latency parity with FreeRDP 3.** Against live Windows desktops, `0.11.0`
  matched `xfreerdp3 3.15.0` locally (151.6 ms UDP / 148.2 ms TCP / 144.0 ms with 100 ms
  key hold vs 149.7 ms AVC444 / 148.3 ms RFX; close 67.2 ms vs 66.1 ms) and beat
  `xfreerdp3` over the ~191 ms WAN link (221.6 ms vs 300.4 ms open; 238.2 ms vs 245.0 ms
  close).

### Checks

- Fork (`1853a4e6`, Rust 1.94.1): `cargo xtask check fmt -v`, strict `--no-deps` Clippy
  across `ironrdp-client` (`rustls,all`), `ironrdp-connector`, `ironrdp-egfx`,
  `ironrdp-rdpeudp`, `ironrdp-rdpeudp-tokio` and `ironrdp-testsuite-core`; tests passed:
  5,649 core, 1,324 extra, 211 `ironrdp-rdpeudp --no-default-features`, 81
  `ironrdp-rdpeudp-tokio`, 92 `ironrdp-egfx`, 13 `ironrdp-connector`, and 161
  `ironrdp-client` (`rustls,all`).
- Application: `cargo fmt --check`, `cargo-machete`, strict workspace Clippy (`-D warnings`),
  private-item Rustdoc (`-D warnings`), workspace tests (126 launcher with stock crates.io
  `iced_tiny_skia 0.14.1`, 125 session, 20 xtask), `cargo xtask check-release`,
  `cargo xtask notices --check` (597 packages, 1,105 licence files) and `cargo xtask website`.
- Still open: hardware H.264 decoding on NVIDIA Linux (proprietary driver exposes
  `VK_KHR_video_decode_h264` and `libnvcuvid.so.1`, not VA-API, so sessions fall back to
  single-threaded `OpenH264Decoder`; see [Performance](PERFORMANCE.md)), and live H.264 /
  AVC444 video from a Windows host configured with AVC444 priority policy.

## 0.11.0, 2026-12-29

The engine is pinned to `3a590315`. Every measurement here compares 0.10.0 with this
version on one busy Linux computer, against a local IronRDP test server. Nothing
was tried against a live Windows computer.

- The app's own checks passed, with 126 launcher and 125 session tests. In the
  fork, formatting, lints and 8,698 tests passed.
- Five alternating runs of each kind, medians, software drawing and decoding:

  | Session | 0.10.0 | 0.11.0 |
  | --- | --- | --- |
  | Key delay during 4K video (RemoteFX Progressive) | 36 ms | 3.1 ms |
  | Key delay during full-screen 4K text | 24 ms | 8.4 ms |
  | 4K video, frames per second | 15.8 | 21.8 |
  | 4K video, memory | 315 MB | 240 MB |
  | 1080p video, processor use | 121% | 92% |

  They were taken before the last reconnection fixes. At 4K the total processor use
  rises, from 105% to 128% for full-screen text, because more frames are drawn.
- Pasting a 4K picture into the remote side at 20 Mbit/s held back keys for up to
  14.3 seconds before and 0.15 seconds now. As PNG the paste itself takes 0.7 seconds.
- With UDP silently blocked, the first picture appeared after 0.26 seconds, down from
  4.3, without added delay, and after 3.6 seconds, down from 7.6, at 180 ms round trip.
- After 10 seconds without a network, 0.10.0 closed the window every time over UDP. This
  version was back in 0.8 seconds with version 3 of the protocol and in 8.8 with
  version 2, which the launcher uses.
- Typing at 200 ms round trip while packets were lost for 100 seconds, average time
  frozen, 0.10.0 against this version: with 15% loss 7.0 and 6.1 seconds over TCP and
  4.5 and 4.1 over UDP (9 to 10 runs each). With 30% loss 69 and 73 over TCP and 66 and
  68 over UDP (23 to 24 runs each). The gap at 30% is within the error, but an earlier
  series pointed the same way, so a small cost is possible. The longest single
  freeze there rose from 55 to 69 seconds over TCP and from 49 to 79 over UDP.
- Without heavy graphics, key delay did not change: 4.7 ms at the 95th percentile
  without the graphics pipeline and 4.4 on an idle desktop, in eight pairs of 40 keys.
  Small updates are acknowledged about 0.1 ms later.
- A minimized 1080p video session went from 98% of a core and 7.8 MB/s to 0.8% and
  nothing.
- Decoded pictures were identical to 0.10.0 for recorded Windows sessions, test clips
  and random data.
- Not tested: a live Windows computer, a gateway, a real suspend and resume, and
  hardware decoding on AMD or NVIDIA graphics. The larger UDP receive window has not
  been seen in use by a Windows computer.

## 0.10.0, 2026-12-28

The program is the same as 0.10.0-rc.3 apart from its version. The engine stays
pinned to `9071d01c`. The records for the three candidates below apply to it.

- The 0.10.0-rc.3 package installed with apt on clean Ubuntu 22.04 and 24.04 and
  Debian 12 and 13, and both programs opened a window there.
- Not tested: H.264 and audio playback from a Windows computer, and hardware
  decoding on AMD or NVIDIA graphics.

## 0.10.0-rc.3, 2026-12-28

This candidate fixes two faults in decoding AVC444 video on the graphics card
that were released in 0.10.0-rc.2. The engine is pinned to `9071d01c`. Nothing
else in the application changed.

- 92 graphics and 8 decoder library tests passed in the fork.
- On Intel graphics with 4K H.264 clips, a second view that changes the reference
  limit used to fail. Both views, and the pair after them, now match pictures
  decoded one at a time.
- After a failed pair, up to 2 pictures were still being decoded on the graphics
  card. Now none are, in 20 tries each way.
- Not tested: H.264 and audio playback from a Windows computer, and hardware
  decoding on AMD or NVIDIA graphics.

## 0.10.0-rc.2, 2026-12-22

This candidate adds H.264 decoding, drawing on the graphics card and adaptive
audio playback to 0.10.0-rc.1. The engine is pinned to `ad63fa7f`.

- The regular suite passed 123 launcher and 117 session tests. In the fork, 5,642
  Core tests passed, plus 92 graphics, 8 decoder and 51 client library tests.
- With a local RDP server and Intel graphics, screenshots of H.264 pictures drawn
  on the graphics card matched software conversion exactly at 1080p and 4K, for
  AVC420 and both AVC444 versions. Vulkan validation reported no errors.
- In the same setup, the median time to handle a 4K picture fell from 30.7 to 5.2 ms
  compared with the build before pictures stayed on the graphics card. For AVC444
  it fell from 41.7 to 6.8 ms.
- Losing the graphics card, a slow graphics card, resizing and 200 failed
  connections in a row were exercised on that setup.
- Not tested: H.264 and audio playback from a Windows computer, and hardware
  decoding on AMD or NVIDIA graphics.

## 0.10.0-rc.1, 2026-12-20

This candidate includes the Quick connect launcher and updater from 0.9.1.
The session sources match the tested December 20 development build below.
The engine remains pinned to `eb6b95e0`. Earlier timings refer to the builds
named in the performance report.

- The workspace checks passed with 123 launcher, 115 session and 20 packaging
  tests. A separate keyring test, two X11 tests and a keyboard layout test
  with Zorin 18.2's GNOME settings brought the total to 262. The screenshot
  publishing task was excluded.
- The release metadata, desktop entry, AppStream metadata, website and
  dependency notices passed validation. The inventory covers 566 packages
  and 1,050 license files.
- The launcher tests cover Quick connect, both sharing shortcuts at the
  default window size, the saved-password controls and independent microphone
  permissions. The packaging tests use `dpkg` to check upgrade order from
  0.9.1 through the candidate to 0.10.0.

## 0.8.4 development build, 2026-12-20

This is a development build. The release version is unchanged. The
[performance report](PERFORMANCE.md) separates live Windows measurements,
emulated Linux guests and repeatable local experiments.

### Build and engine

- Applied the full patch, including new files and the submodule change, to
  a fresh clone. Compared its Git tree to the worktree snapshot. Fetched the
  pinned [IronRDP `eb6b95e0`](https://github.com/AKolenda/ironrdp-winrdp/commit/eb6b95e0d6db6ea4eb6e7df16323d56c87272ca5)
  from the fork. It includes upstream through `afe191d7`.
- Ran `cargo xtask check`, `check-release --tag v0.8.4`, `notices --check`
  and `website`. The dependency inventory covers 563 packages and 1,044
  license files. The regular suite passed 123 launcher, 115 session and
  19 packaging tests. Separate runs exercised a temporary desktop keyring,
  X11 input and the GNOME input-source layout on a Zorin filesystem, bringing
  the total to 261. The website screenshot publishing task was excluded.
- In the fork, 5,629 Core and 1,292 Extra tests passed, plus 211 and 77
  library tests. The 11 display-dependent clipboard tests were exercised
  separately on isolated X11 and Wayland displays. Engine formatting and
  lint checks passed. The review branches are separate from the application pin.

### Package installation

Built two x86-64 packages. The Ubuntu 22.04 build needs glibc 2.35 or newer
and is the compatible package for Zorin 18.2 and Debian 12/13. The native
Debian 13 build needs glibc 2.39 and the time64 ALSA package. Each has its own
SHA-256 checksum and package report. The packager's `live_rdp_tested` field
only describes the packaging command. Session checks ran separately.

Verified hashes, extracted-file checksums, dependencies, package inventory,
launcher startup and installed binaries on isolated Ubuntu 22.04, Ubuntu
24.04, Debian 12 and Debian 13 filesystems. The native build was tested on
Debian 13. Installed, removed and reinstalled the compatible package on
Zorin 18.2. Checked the files with `dpkg -V` in four running guests. These
checks did not upgrade the workstation running the tests.

The package adds a system-wide ordering rule for GNOME Remote Desktop.
When both services start, Remote Login starts after GDM. It introduces no
requirement to start either service. Installation changes no sharing
preference, firewall rule or running session. Removal also removes the rule.
The system and per-user services have separate configuration. On Debian 12
the absent system service remained unavailable. On Zorin and Debian 13,
`systemd-analyze verify` passed for GNOME Remote Desktop and GDM.

### Windows clients and GNOME Wayland hosts

Four private QEMU guests used software CPU emulation. Their only test
listeners were forwarded to loopback. Results cover these desktop and
service versions, including clean installation and restart behavior.

| GNOME host | Signed-in desktop | Remote Login | Detected speaker tone | Detected microphone tone |
| --- | --- | --- | ---: | ---: |
| Zorin 18.2, GNOME Remote Desktop 46.3 | Mirrored | Sign-in and resume | 8,000 / 8,000 ms | 10,500 / 10,675 ms |
| Debian 12, GNOME Remote Desktop 43 | Mirrored | Unavailable | 8,000 / 8,000 ms | Unavailable |
| Debian 13, GNOME Remote Desktop 48 | Mirrored | Sign-in screen | 7,825 / 8,000 ms | 10,025 / 10,325 ms |

The client detected 520 Hz playback. The guest checked for a generated
1 kHz signal in a separate capture interval where supported. The test used
virtual audio devices. It cannot verify physical headsets, actual call
quality or device permissions in Windows.

- The compatibility series records 13 successful authenticated sessions
  across two boots per distribution. A separate clean account on Zorin
  exercised the sharing and administrator approval paths, both sets of
  credentials and persistent TLS fingerprints. Desktop sharing moved
  from 3389 to 3390 after Remote Login started. Both modes remained usable
  after restarting. A first Remote Login attempt timed out and the next
  reached the sign-in screen.
- In a separate package check all six supported desktop and login cases
  reached a picture. On locking each of the three desktops, GNOME kept
  listening but refused desktop sharing before the first frame. Remote
  Login still reached the greeter on Zorin and Debian 13. Unlocking restored
  all three sharing connections with the original credentials.
- FreeRDP 3.15 read the exported `.rdp` shortcuts and reached all three
  desktops and four sign-in screens. Only the destination changed to
  point to the private test port. Credentials were supplied separately
  and certificate fingerprints checked. Three of these seven observations
  are also included in the boot series below. The built-in Windows
  client (`mstsc.exe`) was not run.
- On Zorin 18.2, disconnecting a resized virtual monitor in the signed-in
  session caused Mutter to exit. The launcher restricts desktop sharing
  to mirroring on Zorin 18 and requires an explicit switch for a pre-existing
  virtual monitor. This restriction is separate from the remote GDM session.
- On Debian 12 the emulated GNOME desktop could take tens of seconds to
  produce its first picture. In three more pairs, connecting took a median
  104 ms with the graphics pipeline and 112 ms with bitmaps. The picture
  appeared after 17.4 and 14.1 seconds respectively. Bitmaps were slower
  in one pair. Disabling animations still gave 14–17 seconds in three
  observations. The defaults were retained. These guest timings should
  not be extrapolated to physical hardware.
- On Debian 12 GNOME Shell crashed once during a virtual touchscreen
  hotplug test with the launcher open. The crash did not recur in two
  trials without the launcher, including one after an RDP disconnect.
  A standard mouse opened sharing successfully. The cause is unknown.

### Zorin sign-in after a cold boot

With GNOME Remote Desktop `46.3-0ubuntu1.2`, four attempts on two stock
boots reached an authenticated socket but lacked the GNOME handover
object. Starting the service after the display manager removed this
failure in the test. Restoring the original order reproduced it.

The separate handover series contains **19 attempts on nine boots**,
including the unmodified system, a manual restart, two ordering experiments,
reversion and checks with the installed package. In the five packaged
boots, four first attempts succeeded and all five eventually succeeded.
Of ten attempts, eight reached a picture. Two early connections on one
boot hit the guest's timeout while GDM was starting. Retrying on the same
boot worked with both clients. On two further boots, connecting immediately
after the port opened took 26.8 seconds with FreeRDP and 25.8 seconds with
Win RDP. A listening TCP port alone cannot prove the greeter is ready.

One packaged run used the keyboard through GDM to create an active remote
Wayland session. It changed from 1280 × 720 to 1440 × 840, accepted input,
disconnected, authenticated again and returned to the same session and
running application. The identity check used the guest session ID and
running process. This test resumed an existing *remote* session. Reaching
the login screen does not unlock an existing local desktop. Save local
work before signing in remotely.

## 0.8.4 development build — 2026-12-15

The following checks cover the Linux session and launcher during development.
The version number is unchanged. See [Performance](PERFORMANCE.md) for the
paired timings, hardware, engine revisions and network replay.

The package pins [IronRDP `4cb5ac2b`](https://github.com/AKolenda/ironrdp-winrdp/commit/4cb5ac2b18e628e79acdf78c6f5cedf49d6ddcb8).
The engine checks passed 6,692 tests, with another 11 clipboard tests run
separately on isolated X11 and Wayland displays. The application passed 102
session, 103 launcher and 18 build-tool tests, including the desktop keyring
and X11 checks. The screenshot publishing task was left out because it
rewrites the website assets. The Windows timings used earlier builds as
documented in the performance report.

| Environment | Observed result |
| --- | --- |
| Two Windows desktops over RDP-UDP v2 | All 12 comparison sessions and two additional package checks closed normally. The 72 individual resizes and 24 scripted drags each sent one final layout and received a matching graphics reset. All 80 Start menu changes were observed. No resize caused a reconnect. |
| Keyboard under load | A loopback RDP server received all 33,600 generated presses and releases in order across two comparisons. The first used 14,400 events. The repeat used 19,200 and included a longer run under heavy graphics load. Some runs had longer delays despite a lower median. |
| Input after a slow frame | A further 22,800 events arrived in order in 76 runs comparing scheduling limits. Allowing up to eight turns for input reduced the 95th percentile in 19 of 24 evenly spaced pairs. Grouped input had a slightly higher median. |
| Packaged input scheduling | Three 56-session comparisons at `6d8e05a6` delivered all 50,400 events in order. Under graphics load the median fell in 60 of 60 pairs and the 95th percentile fell in 59. Idle results were mixed. Five earlier comparisons delivered another 84,000 events in order. |
| Input starvation and shutdown | Six active-loop and channel tests passed 100 consecutive runs. A transport could become eligible after eight deferred reads, an unused input reservation left both readers active, and immediate close and clipboard channel loss could each interrupt pending input. |
| Loopback RDP with virtual speaker and microphone devices | The Ubuntu build confirmed all 990 playback blocks. The server received 79 microphone packets at 16 kHz mono, then 499 at 48 kHz stereo after changing the format in the same connection. The Debian build confirmed all 993 blocks and sent 71 mono and 499 stereo packets. The server detected the generated signal in both modes with each build. |
| Audio during typing and graphics updates | Twelve sessions across both builds delivered 3,600 ordered key events, 11,804 playback confirmations and 9,052 microphone packets. Every transmitted block was confirmed. The local server also discarded 144 blocks before sending them. All sessions switched microphone formats while typing and showed screen updates. |
| Native audio input tested separately | Upstream `338eb602` declined a 48 kHz stereo source for a 16 kHz mono wire format. In each of four runs the fork at `6d8e05a6` delivered 25 mono packets, then 80 stereo packets after a live switch. All 420 packets carried the injected 1 kHz tone and the negotiated 1,920 bytes. |
| Interrupted loopback connection | With a server-issued reconnect cookie the session reached connected state again 1.02 s after reconnecting began on the Ubuntu build and 1.01 s on the Debian build. Both rendered a new frame and delivered three key events. Disabling recovery, omitting the cookie, or closing during recovery prevented a second connection. |
| Resize ignored by the server | The client stayed connected beyond the old ten-second fallback, scaled the existing frame and kept input mapped to the remote desktop. Fixed resolution and dynamic sizing were checked separately. |
| X11 and headless Wayland | The release binaries displayed the synthetic server desktop. X11 tests covered repeated keys, composed Unicode input, keyboard layout selection, dragging to the bottom-right pixel, visibility changes and launcher lifecycle. |
| Native clipboard | Three X11 tests under Xvfb and eight Wayland tests under a private headless Sway compositor exercised the clipboard backends. These are local backend checks with no Windows clipboard involved. |
| Package startup | Both extracted programs opened windows under Xvfb. Without the X11 keyboard library both version checks still passed, but the new window check caught the launcher failure. The workflow also checks the keyboard and input libraries before it installs the test tools. |
| Connection and shutdown | Silent negotiation and TLS endpoints hit the connection deadline. Certificate choice and changed-certificate prompts, a private desktop keyring, normal quit and a lost launcher were exercised. The launcher shutdown cases left no running session. |

Both builds passed 16 desktop and audio checks and four reconnect checks.
We used the launcher test harness for the keyring round trip and extracted
release binaries for the other scenarios. The engine includes upstream
changes through [`72ff6936`](https://github.com/Devolutions/IronRDP/commit/72ff6936edf922fd31044716979a5942de79bede),
including the merged [ClearCodec fix](https://github.com/Devolutions/IronRDP/pull/2760)
and [UDP acknowledgment recovery](https://github.com/Devolutions/IronRDP/pull/2759).
The compositor now releases spare storage after clipping and discards
pending and completed frame buffers on a desktop reset. Tests cover both
fully clipped and partially visible updates with disjoint tiles.

| amd64 package built on | SHA-256 |
| --- | --- |
| Ubuntu 22.04 | `0346bbe7795aa60ea1fb3f2e1e653c9d9f983d43dd6237b4f588a2ccf3d95ffa` |
| Debian 13 | `9021354ff361a52c9bcd6424c31e96584bae51d6e9384ad2b4de665ef3c60a28` |

The Ubuntu build installed with apt on Ubuntu 22.04, Ubuntu 24.04,
Debian 12 and Debian 13. Both windows opened on each distribution and the
installed executables matched those in the package byte for byte. A
same-version reinstall on Debian 13 also passed. The slim image excludes
documentation by default, so a separate run enabled it and checked the
packaged notices. These installations used isolated filesystems, leaving
the host installation unchanged.

The two Windows hosts did not request microphone capture in the live runs.
The media checks used generated signals on a private virtual audio setup.
Physical headsets, a conferencing call, end-to-end acoustic latency and packet
loss on the underlying links were outside these measurements.

## 0.7.6 release — 2026-09-13

The 0.7.6 release contains the current simple/full launcher, native session
controls, connection/clipboard patches, AGPL-3.0-only project licensing, and the
guided website tour. It adds two behaviour changes over 0.7.5: Settings no longer
open at startup, and a refused connection is reported instead of closing the
session window silently. This records actual checks rather than treating
compilation as a live protocol test.

| Area | Result |
| --- | --- |
| Launcher | 23 Chromium checks with mocked native commands passed: blank optional names, address retention, draft cancellation, saved options, IP matching, and no automatic inbound sharing. |
| Credential errors | Compiled actual command helper; failing child arguments and stderr cannot expose the test password. |
| Native core | 2 CTest tests passed. |
| Packaging recovery | 17 Python tests passed; version metadata consistent at 0.7.6. |
| Connection failures | 8 Rust tests passed covering the failure classification, the NTSTATUS wording, JSON escaping of server-supplied text, and the unchanged transport record. |
| Live refused sign-in | Session binary against a Windows test host with a deliberately wrong password: CredSSP returned STATUS_LOGON_FAILURE, the session published `reason: credentials` and exited 76. Repeated through the rebuilt launcher on X11: the toast and the Connect dialog both reported "The user name or password is incorrect." and the dialog reopened focused and empty. |
| Live unreachable host | TCP connect refused on a closed port produced `reason: network` with the engine's error text, not a credentials message. |
| Startup | The rebuilt launcher opened straight to the computer list with a library whose stored `openSettings` is still `true`, confirming the retired preference is ignored and old libraries still load. |
| Builds | Launcher and standalone session 0.7.6 release builds passed with locked dependency resolution. |
| Clipboard backend | 14 Rust tests passed, including handshake timing, stale responses, timeout recovery and image conversion. Targeted clippy passed. |
| Live clipboard | Linux X11 session to a Windows test host over TCP: local text pasted exactly; remote edited text copied back exactly. Physical Ctrl shortcuts exercised. Test document discarded. |
| Sharing preferences | Effective RDP configuration confirmed clipboard disabled and audio disabled when those options are off. |
| Package | Both binaries included, dependencies resolved, relocated library checks passed, SHA-256 file produced. |
| Website | Desktop 1440 px and mobile 390 px layouts rendered without console errors; the CSS-only guided cursor tour and release link were verified locally. |

## Known validation gaps

- Native Wayland clipboard, live image transfer and file clipboard transfer were
  not verified in this run. File clipboard transfer is not supported by the Linux backend.
- The live regression test for the 0.7.6 changes used TCP. A fresh RDP-UDP regression
  run was completed afterwards and is recorded in the 2026-09-18 addendum below; a
  comparison on a lossy or high-latency link is still missing.
- Microphone, printer redirection, remote audio output, and a clean-distribution
  installation still require validation before making broad compatibility claims.
- Rust dependency inventory covers 640 packages and every one of them now carries
  collected upstream licence text; see the 2026-09-18 addendum below for how the last
  nineteen were obtained and for the three documented exceptions.
- The private Qt/FreeRDP runtime has source archives and local FreeRDP patches recorded;
  the exact installed shared-library build configuration is not attested.
- The installer was built and inspected, but not installed over the system package:
  this environment requires an administrator password for installation. The launcher and
  session binaries were run from the build tree for the checks recorded above.
- A successful sign-in was not re-run for this release: the failure paths were exercised
  live, and the unchanged connected-session transport record is covered by a unit test
  rather than by a fresh live desktop.

The original private repository remains private. The public repository is a new
source snapshot with independent Git history, not a fork or a rewritten copy of
that private history. Internal handoff notes and real desktop screenshots are
excluded. The audited IronRDP dependency remains a normal submodule pinned to its
public `winrdp` branch revision.

## Addendum — 2026-09-18

Checks run after the 0.7.6 release, against the released source and the 0.7.6 binaries.

| Area | Result |
| --- | --- |
| Dependency notices | All 640 Rust packages now carry collected upstream licence text (previously 621). The nineteen crates that publish no licence file inside their crates.io archive were collected verbatim from each crate's own upstream repository, pinned to the commit recorded in the archive's `.cargo_vcs_info.json`, and every one of those packages records that provenance under `notice_source`. Each file was re-downloaded from the pinned revision and compared byte for byte against what is stored here. |
| Notice exceptions | Three cases needed an explanation rather than a straight copy and are listed under `notice_exceptions`, with the reasoning repeated in a `NOTICE.md` beside the affected texts: `selectors 0.36.1` (MPL-2.0; no licence text exists in the archive or upstream, so the canonical Mozilla text is reproduced), `dasp_sample 0.11.0` (upstream ships the short Apache application notice under the name `LICENSE-APACHE`; the MIT half of the disjunction is complete), and `drm-fourcc 2.2.0` (the published revision carried no licence file; the MIT text upstream added later is reproduced). |
| Notice regression guard | `tests/notice_checks.py` verifies the manifest against the tree — every referenced file present with a matching SHA-256, no unreferenced files, no package left without a notice, every `notice_source` URL pinned to a full revision, and the recorded IronRDP revision matching the submodule pointer. It runs in CI alongside the existing source checks, and was itself checked by tampering with a licence file and by adding a stray file. |
| RDP-UDP regression | Six live sessions from this Linux build (X11) to two Windows 11 hosts on the local network. Every run negotiated RDP-UDP version 2, reported `reliable_udp=true` within 0.1 s of connecting, decoded graphics-pipeline frames over the reliable tunnel, and exited without an active-session error. The TCP control runs reported `reliable_udp=false` as expected. |
| UDP against TCP | Four paired 34 s runs (UDP, TCP, TCP, UDP) driving identical scripted activity on the remote desktop: mean 7.8–9.8 fps on UDP against 7.1–9.2 fps on TCP, 0.13–0.49 MB against 0.15–0.22 MB, 1.5–4.5 ms decode time per frame against 2.1–7.8 ms. Run-to-run variation on one transport is larger than the difference between transports, so these runs confirm parity on a clean LAN rather than an advantage either way; frame rate is bounded by how much the remote screen changes. |

| 0.7.7 package | Rebuilt with the dependency fix and compared against the released 0.7.6 package: the eight bundled-library dependencies are gone (`qt6-base-abi (= 6.4.2)`, four `libqt6*`, two FreeRDP, WinPR) and the six X11/Wayland libraries the session opens at run time are declared, with no duplicates. Restoring the old ordering now fails the build rather than producing that package silently. Installation on a clean distribution is still untested here. |
| 0.7.7 checks | 14 session unit tests, clippy clean on the session crate with `-D warnings`, 17 packaging recovery tests, the command-failure redaction check, the dependency-notice check, the release-metadata check (now covering the install commands, the download link and these notes), the website build, AppStream and desktop-entry validation, and 29 launcher checks in Chromium including the refusal path, the "last opened" stamp and the dialog-reuse guard. Every one of these now runs in CI; before this release only the Python and `node --check` steps did. |
| 0.7.7 session behaviour | Verified against the built binary: an unusable destination now exits 78 and publishes `{"state":"failed","reason":"config",…}` to the status file instead of exiting 1 with an empty log, and `--version` still prints and exits 0 so packaging is unaffected. |

Still open after this addendum: native Wayland clipboard, live image and file clipboard
transfer, microphone, printer and remote audio behaviour, clean-distribution installation,
the exact Qt/FreeRDP runtime build configuration, and a UDP comparison on a lossy or
high-latency link.

One observation worth recording rather than fixing: on the first connection to a host that
had been idle, the server ran repeated network auto-detect cycles for about 14 s, roughly
20 MB of traffic that produced no decoded frames, while `ironrdp-session` logged the
bandwidth-measure PDUs as "not yet implemented" (`crates/ironrdp-session/src/x224/mod.rs`).
Only RTT requests are answered today. Later connections to the same host showed none of it,
so the behaviour could not be reproduced on demand and no change was made.

## Provisional 0.8.0 integration — 2026-09-26

The native Rust launcher, shared framebuffer, session-module cleanup and shared
network-autodetection responder are being integrated. The results below were
completed on the protocol branch at fork commit
`df5cdd417de708e6b9f57b3efb2f42ab2e5fdaac`; they do not certify the final combined
build. No live Windows host or existing user session was used for these checks.
The earlier observation that only RTT requests receive responses is superseded
by this implementation; its relationship to the historical cold-connection delay
has not been established by a live test.

| Protocol check | Completed result |
| --- | --- |
| Core test suite | `cargo test -p ironrdp-testsuite-core --locked`: 1,657 passed, 2 ignored. |
| Focused autodetection tests | 84 passed, covering wire/state behavior, byte accounting, saturation, mismatched stop requests and activation-state transfer. |
| Strict Clippy | Passed with `--all-targets --no-deps --locked -- -D warnings` for `ironrdp-autodetect`, `ironrdp-connector`, `ironrdp-session`, `ironrdp-fuzzing` and `ironrdp-testsuite-core`. |
| Server example | Strict Clippy passed for the server example with `cliprdr,connector,rdpsnd,server` features. |
| Minimal client build | `cargo check -p ironrdp-client --features rustls --locked` passed with an existing unused `reply_tunnel` warning. This was not a warning-free client Clippy result. |
| `no_std` responder | `cargo check -p ironrdp-autodetect --no-default-features --locked` passed. |
| Fuzz target | `cargo check --manifest-path fuzz/Cargo.toml --bin autodetect_state --locked` passed. The target compiled; no libFuzzer campaign was run. |
| Formatting | Rustfmt checks passed for the 14 changed Rust files; `git diff --check` passed. |

The completed local framebuffer comparison and its separate test results are
recorded in [FRAMEBUFFER-PERFORMANCE.md](FRAMEBUFFER-PERFORMANCE.md). Those are
synthetic loopback TCP/X11 measurements, not Windows or Wayland validation.

Final combined application/fork static checks, regenerated dependency notices,
release builds, package inspection and integrated smoke checks remain pending
at this checkpoint. No final installation, deployment or live protocol result is
claimed here. Windows-host bandwidth measurement/reactivation, native Wayland,
redirected microphone/printer/audio, live image clipboard transfer and a clean
supported-distribution installation remain validation gaps; Linux file clipboard
transfer is unsupported. A lossy/high-latency UDP comparison is also still open.

## Combined 0.8.0 verification — 2026-09-26

The combined application uses IronRDP revision
`bc4759e2e1245e0d7ebcaf3b7a3f76d7c161a741`. The following checks ran after the
launcher, renderer, autodetection and static-analysis changes were integrated.

| Check | Result |
| --- | --- |
| Application quality gate | `cargo xtask check` passed: formatting, unused direct dependencies, strict Clippy for all targets, private-item Rustdoc with warnings denied, and 99 tests (50 launcher, 33 session, 16 tooling). The screenshot-export test is intentionally ignored by the normal test run. |
| Fork quality gate | `cargo xtask check fmt -v` and `cargo xtask check lints -v` passed using the fork's pinned Rust 1.94.1 toolchain. The latter checks the entire workspace and all targets with `helper,__bench` features and warnings denied. |
| Combined fork tests | `cargo test --locked -p ironrdp-testsuite-core -p ironrdp-testsuite-extra -p ironrdp-rdpeudp -p ironrdp-rdpdr-native` passed: 1,657 core tests (2 ignored), 109 extra tests, 195 UDP tests and 6 printer tests. The Windows-only printer test target ran no tests on Linux. |
| Client shutdown regressions | `cargo test -p ironrdp-client --features rustls,all --lib` passed 47 tests. New cases distinguish expected EOF/reset/aborted errors after local shutdown from unsolicited closure, decoding failures and other read errors. The client disables automatic library-test discovery, so CI requests this target explicitly. |
| Responder build boundaries | The final fork passed `cargo check -p ironrdp-autodetect --no-default-features --locked` and `cargo check --manifest-path fuzz/Cargo.toml --bin autodetect_state --locked`. This verifies the `no_std` build and fuzz-target compilation, not a fuzz campaign. |
| Dependency notices | Regenerated and verified: 530 packages, 982 licence files, and the committed fork revision matches the inventory. |
| Release metadata | `cargo xtask check-release --tag v0.8.0`, AppStream validation and desktop-entry validation passed. |
| Package | `cargo xtask deb` built both release binaries and the amd64 package. Exact binary versions, dynamic dependencies and relocated executables were checked by the packager. The package checksum verified: `e3edf082c53f3b0cf673d931e1acabbb795eec18dd53a9145165096c4a213663`. No system package was installed. |
| Packaged desktop smoke | The extracted final package launched its sibling session executable with an isolated profile on Xephyr/Openbox X11. Quick connect, rendered frames, keypad Enter/Divide/Menu extended scan codes, fullscreen, bar hide/reveal, window padding/clipping and dialog cancel passed. Requested Disconnect produced `connected -> closed`. A closed loopback port produced `failed/network`; stopping the owned server without requesting close produced `connected -> failed/session`. The server logged 227 RTT and 17 bandwidth measurements. |
| Website | Rebuilt with `cargo xtask website`. Headless Chromium at 320, 390, 768 and 1,440 pixels reported no page, console or request errors, no horizontal overflow and all images decoded. The download targets GitHub's latest release. Narrow navigation wrapping was fixed and rechecked. Wrangler's deployment dry run passed with 11 static assets. |
| Review | Independent review covered launcher failure state, shared rendering, protocol response state, package-version checks, the fork's conditional simplifications and publication history. Newly published source/history was checked for private credentials and attribution. |

CI runs the application's quality gate and separately checks the exact pinned
fork with the same formatting, Clippy and test-suite commands above.

The packaged smoke used TCP and a synthetic loopback server. That server does not
complete dynamic desktop resizing: a resize timeout exercised reconnection and
local presentation, not a successful Windows resize negotiation. Native Wayland,
Windows-host measurement/reactivation, redirected devices, live image clipboard
and a clean-distribution installation remain unverified for this build.

### Publication follow-up

CI exposed a dependency-notice parser issue when `CARGO_TERM_COLOR=always`
colored Cargo's repeated-node marker. The failure was reproduced locally;
requesting `--color never` for the machine-read dependency tree fixes it without
changing or weakening the inventory. The forced-color notice check, xtask
formatting, strict Clippy and all 16 tooling tests pass after the fix.

The website was deployed to <https://winrdp.app/> as Worker version
`41127004-0fa0-40e5-bcdd-847b48852db2` (deployment
`daa06e12-da99-4af7-a709-e181663591da`). Production checks at 320, 390, 768 and
1,440 pixels returned HTTP 200 with no overflow and all five image elements
loaded. Served CSS, logo and screenshots match the build; the custom missing-page
response returns HTTP 404 with a working home link. The latest-release link still
resolves to published release 0.7.7; the 0.8.0 package above was built locally.

Cloudflare injects an analytics beacon that the site's existing CSP blocks,
producing one console warning and one blocked request per page load. Page assets
and navigation work. Neither the CSP nor analytics settings were changed.

### Native Wayland check — 2026-09-27

The tagged 0.8.0 package (`07026073bc4516fcb110384a432be2fea13d59dc247c73388f2ab2cc049926c5`)
was extracted and run as native Wayland clients, with no X11 display, under a nested
Weston 13 compositor using its software (pixman) renderer. The launcher drew both
layouts' simple window and its dialogs. It started the packaged session, which
connected over TCP to the fork's example server, presented frames through `wl_shm`
with client-side decorations, reported `TCP`, and stamped "last opened". Closing the
session window ended it cleanly. A copy of a library written by 0.7.4 (five computers,
dark appearance, the retired `openSettings` preference) loaded unchanged. The server
does not complete dynamic resizing, so the Wayland window's first resize fell back to
reconnecting after 10 s, as on X11. Clipboard redirection was off: Weston offers no
data-control protocol and no X11 fallback there.

Not covered: GNOME Shell's own Wayland compositor, and any Windows host. This build
has not yet been connected to a Windows computer.

### Release package — 2026-09-27

The published package was built by the **Prepare draft release** workflow from tag
`v0.8.0` in an Ubuntu 22.04 container
(`c3cdcc202ee4d9e7f584748b33c06bfb4bae976a00a4de2ce1c7f404219ce805`). Its Depends ask for
glibc 2.35 and `libasound2` instead of the 24.04 build's glibc 2.39 and
`libasound2t64`. The same workflow installed it with apt on clean Ubuntu 22.04, Ubuntu
24.04, Debian 12 and Debian 13 containers and started both programs (`--version`); all
four passed. This replaces the earlier note that clean-distribution installation was
unverified, for those four distributions; no desktop session was started in them.

The maintainer installed the 0.8.0 build from the same source on their desktop and
connected to their Windows computers before publication.

On 2026-09-27 the history of this repository and of the fork's `winrdp` branch was
rewritten to remove commit-message attribution trailers. Trees are unchanged; the
IronRDP commit hashes quoted above are the rewritten ones.

