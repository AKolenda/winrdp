# Build Win RDP on Linux

Win RDP builds a binary Debian package containing the launcher and the IronRDP
session window. Build as a normal user on the oldest Debian/Ubuntu-based
distribution you intend to support; packages built against newer system libraries
may not run on older distributions.

## Get the source

```sh
git clone --recurse-submodules https://github.com/AKolenda/winrdp.git
cd winrdp
```

For an existing checkout, initialize the pinned IronRDP fork before building:

```sh
git submodule update --init --recursive
```

The fork lives on the
[`fix/vaapi-picture-pairs` branch](https://github.com/AKolenda/ironrdp-winrdp/tree/fix/vaapi-picture-pairs).
The pinned [fork revision `9071d01c`](https://github.com/AKolenda/ironrdp-winrdp/commit/9071d01c3684bf757d3e1283473d6dfed5413d5b)
includes Devolutions/IronRDP through
[`afe191d7`](https://github.com/Devolutions/IronRDP/commit/afe191d7de457ec9766de6ac4097ee431f61ee73).
Use the committed submodule revision for reproducible builds.

## Install dependencies

Install a current stable Rust toolchain through [rustup](https://rustup.rs/), and a
C toolchain for it to link with (`sudo apt install build-essential`); the IronRDP
fork uses edition 2024. Then:

```sh
cargo xtask install-deps
cargo --version
rustc --version
```

`cargo xtask` runs the project's build, packaging and release tasks, which are Rust
too (`xtask/`); no Python, Node or Tauri CLI is needed. `install-deps` uses apt and
requests sudo only to install packages.

Everything is Rust: there is no C or C++ engine and no Qt or FreeRDP to install.
The launcher is a native window and no longer needs GTK or WebKitGTK. The helper
installs the ALSA and zlib development packages the executables link, the
Wayland, X11 and xkbcommon libraries both windows open at run time, CMake, which
a Rust audio crate uses to build the Opus codec it bundles, and NASM, which assembles
the vector code of the bundled OpenH264 decoder. Without NASM the decoder still builds,
but runs much slower. Keep the committed
`Cargo.lock`.

## Build and install

```sh
cargo xtask preflight
cargo xtask deb
sudo apt install ./dist/winrdp-next_0.10.0_amd64.deb
winrdp-next
```

Use the filename printed by the build on other architectures. The default build
uses four jobs; set `WINRDP_JOBS=2` on lower-memory systems. Both Rust executables
build with `--locked`. The build runs the workspace's Rust tests, verifies executable
link dependencies, packages both executables, and writes SHA-256 checksums next
to the Debian package. Build logs are under `logs/`. To package executables you
have already built, run `cargo xtask package`.

The package installs `winrdp-next` and `winrdp-session` and bundles no native
libraries; glibc, ALSA, the X11 and Wayland libraries and graphics drivers come from
system packages.
Review [third-party notices](docs/THIRD-PARTY.md) before publishing binary releases.
Downloads should be attached to [GitHub Releases](https://github.com/AKolenda/winrdp/releases).

## Desktop sharing

Hosting is optional. A GNOME or Zorin Wayland session uses the distribution's
GNOME Remote Desktop service and the user's existing keyring. For a minimal
GNOME installation on Debian or Ubuntu, install the missing components with

```sh
sudo apt install gnome-remote-desktop gnome-control-center gnome-keyring iproute2 libglib2.0-bin openssl xdg-user-dirs
```

Sign in to the graphical desktop and use [Share this PC](README.md#connect-from-windows-to-zorin-or-debian).
Only the separate system Remote Login option needs administrator approval on
an already provisioned machine. Do not pass a sharing password to `grdctl` on
the command line. Win RDP uses GNOME's private settings interfaces.

The Debian package ships a vendor systemd drop-in at
`/usr/lib/systemd/system/gnome-remote-desktop.service.d/60-winrdp.conf`.
It orders system Remote Login after GDM when both services start. This
avoids a missing login handover seen on Zorin 18.2 with GNOME Remote
Desktop 46.3. It adds no activation dependency, changes no user service
and runs no administrator helper. Installation and removal leave running
sessions alone. Reboot to apply the ordering change. Removing the package
removes this rule and leaves GNOME's own sharing preferences intact.

## Verify changes

```sh
cargo install cargo-machete --version 0.9.2 --locked
cargo xtask check
cargo xtask check-release
cargo xtask notices --check
cargo xtask deb
```

`check` runs rustfmt, unused-dependency analysis, Clippy with warnings treated as
errors, Rust documentation checks and the workspace tests. It uses the same
commands as CI. See [development guidelines](docs/DEVELOPMENT.md) for the module
boundaries and the policy for adding or suppressing checks.

After a dependency change, `cargo xtask notices` regenerates the third-party notice
inventory. The check reads the IronRDP pointer in `HEAD`, so commit the updated
submodule pointer and the generated notices together before verifying the new
revision. `cargo xtask` with no command lists every task.

A successful build does not validate live RDP behavior. Before a release, test
new and saved computers, invalid credentials, resizing and fullscreen, reconnect,
clipboard in both directions, and TCP fallback when UDP is unavailable. Verify
clipboard text on X11 and Wayland separately. Test any advertised image, audio,
microphone or printer support on an actual supported Windows host.

## Troubleshooting

- Missing submodule sources: run `git submodule update --init --recursive`.
- Missing development libraries: run `cargo xtask preflight` and use its errors to
  identify packages.
- Session binary missing: build both executables with `cargo xtask deb`. For
  development only, `WINRDP_SESSION_BIN` can select another session executable.
- Native window controls fail: try `WINRDP_SYSTEM_FRAME=1 winrdp-next`.
- Compare TCP and UDP: launch with `WINRDP_UDP=0` or `WINRDP_UDP=1`.
- Graphics pipeline: `WINRDP_EGFX=0` forces the legacy bitmap path.
- Video decoding: `WINRDP_H264=software` skips the GPU and `WINRDP_H264=0` turns H.264 off.
- Window drawing: `WINRDP_RENDERER=software` stops the session window using the GPU.
- Build fails: inspect the final error in `logs/build-*.log`; logs may contain
  local paths or hostnames, so redact them before posting an issue.

To uninstall the package while retaining user settings:

```sh
sudo apt remove winrdp-next
```

## Runtime switches

For rows with two names, the launcher reads the first variable and passes
the second to `winrdp-session`. When starting the session binary directly,
use the second name. Enable UDP and EGFX explicitly in standalone tests.
Run `winrdp-session --help` for per-session options.

| Variable | Default | What it does |
|---|---|---|
| `WINRDP_UDP` / `IRONRDP_UDP` | `1` | Reliable RDP-UDP transport. `0` keeps the session on TCP. A failed UDP bootstrap falls back to TCP on its own. |
| `WINRDP_UDP_OFFER` / `IRONRDP_UDP_OFFER` | `2` | RDP-UDP version to offer. Run by hand, the session binary offers version 3 unless this is set, and hosts that do not implement it never answer the SYN. |
| `WINRDP_EGFX` / `IRONRDP_EGFX` | `1` | The graphics pipeline (MS-RDPEGFX). `0` falls back to bitmap updates. |
| `WINRDP_FULLSCREEN` | from the connect dialog | Opens the session window borderless full screen. |
| `WINRDP_KEEP_RESOLUTION` | fixed profiles only | `1` keeps the desktop resolution and scales it into the window. The launcher derives this from the saved resolution. |
| `WINRDP_KEYBOARD_LAYOUT` | detected at connection time | Hexadecimal Windows keyboard layout ID. An explicit `--keyboard-layout` takes precedence. Use `0` for the server default. |
| `WINRDP_AUTO_RECONNECT` | enabled when supported | `0` disables reconnecting after a transport interruption, which is otherwise tried for up to five minutes. It requires a server-issued cookie and respects Remote Credential Guard, the profile’s reconnect opt-out and its `autoreconnect max retries`. |
| `WINRDP_PRINTER` | unset | Offers a printer to the session: `default`, a CUPS destination name, or `folder:<dir>` to keep jobs as PostScript files. |
| `WINRDP_TITLE` | the saved computer name | The session window title, and the name the disconnect dialog asks about. |
| `WINRDP_STATUS_FILE` | set by the launcher | Where the session publishes its transport, and why it stopped. The launcher reads it for the tab badge and the failure message. |
| `WINRDP_SESSION_BIN` | the installed binary | Another session executable, for development. |
| `WINRDP_SYSTEM_FRAME` | unset | `1` uses the system window frame for the launcher window. |
| `IRONRDP_LOG` | `info` in the launcher, `warn` standalone | Set `info,ironrdp_perf=debug` to include per-second performance measurements. |
| `WINRDP_ROTATE_LOG` | `1` in the launcher | Rotate a session log at 4 MiB and keep one previous segment with the `.1` suffix. Standalone file logs opt in with `1`. |

Use `--audio-output-device` and `--audio-input-device` with a device name
or ID. Omitting them follows the system defaults. Playback uses a 50 ms target unless a profile or
`--audio-latency-ms` specifies another value (20–2000 ms).

`--microphone` enables recording. In single-device mode, a file with
`audiocapturemode:i:1` can also enable the selected microphone. The session
ignores file settings that offer multiple devices or let the remote server
set a persistent default. Use `--multiple-audio-devices` to list local
outputs for a compatible server. Add `--microphone` to list inputs too.
Use `--audio-disable` with both switches to offer only inputs. Each
microphone stream has its own capture worker. The single-device channels
remain available for hosts without multi-device support.

### Reading a session log

- `RDP-UDP handshake complete version=2` — the tunnel came up.
- `session transport reliable_udp=true udp_version=2` — graphics are on the tunnel.
  The window title and the launcher tab show the same thing (`UDP v2` or `TCP`).
- `session perf transport="udp" fps=… kbps=… busy_pct=…` reports per-second
  activity, conversion and presentation costs when performance logging is enabled.
- `RDP-UDP stats` at tunnel shutdown reports duplicate and out-of-order
  packets, client retransmissions, receive-window drops and smoothed RTT for
  versions 1 and 2. A retransmission can reflect lost feedback or reordering.
  These counters cannot establish the physical link's loss rate.
