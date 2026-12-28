# Development

Run `cargo xtask check` before submitting changes. It runs the same checks as CI:

- rustfmt for the three application workspace packages;
- cargo-machete for unused direct dependencies;
- Clippy for every workspace target, with warnings treated as errors;
- Rustdoc, including private items, with warnings treated as errors;
- workspace tests, including the launcher's simulated interaction tests.

Install the dependency checker with
`cargo install cargo-machete --version 0.9.2 --locked`.
Release metadata, dependency notices and the website have separate checks:
`cargo xtask check-release`, `cargo xtask notices --check`, and `cargo xtask website`.
These also run in CI. See [BUILDING.md](../BUILDING.md) for system dependencies.

The draft release workflow installs the package on each supported distribution.
It checks the X11 dependencies before installing any test tools, then opens the
launcher and the session on an isolated Xvfb display. The session uses a private
local RPC socket, so the check needs no Windows account. Both tests wait for
a visible window belonging to the launched process. A version check exits
before the desktop libraries load.

## Responsibilities

| Area | Responsibility |
| --- | --- |
| `launcher/src/app.rs` | Window state and the explicit message dispatch. |
| `launcher/src/app/model.rs` | Dialog state, messages and shared connection options. |
| `launcher/src/app/computers.rs` | Selecting, editing and saving computers. |
| `launcher/src/app/connections.rs` | Starting sessions and applying their status updates. |
| `launcher/src/app/hosting.rs` | GNOME service changes, temporary sign-in display and shortcut requests. |
| `launcher/src/host.rs` and `launcher/src/host/` | Service discovery, GNOME settings, credentials, certificates and Windows shortcut files. |
| `launcher/src/view/` | Simple and full layouts, dialogs, settings and shared controls. |
| `launcher/src/backend.rs` | Filesystem/process boundary and the in-memory test backend. |
| `launcher/src/watch.rs` | Waiting for session processes to end or publish a status, so the window redraws only for a change. |
| `launcher/src/audio.rs` | Local device discovery, saved device IDs and playback buffer options. |
| `launcher/src/library.rs` | Persisted profiles, validation and atomic library writes. |
| `session/src/app.rs` | Native window events and presentation orchestration. |
| `session/src/certificate.rs` | Certificate questions, endpoint-specific exceptions and change confirmation. |
| `session/src/damage.rs` | Clipped rectangles, buffer-age history and pixel copies. |
| `session/src/drawing.rs` | Shared software drawing and text primitives. |
| `session/src/gpu.rs` | Optional Vulkan presentation: desktop texture, H.264 color conversion, scaling and overlay blending. |
| `dmabuf/src/lib.rs` | Copies pictures from the GPU's video decoder to wgpu without passing through memory. |
| `session/src/input.rs` | Bounded input delivery, backpressure and releasing held keys/buttons. |
| `session/src/locks.rs` | X11 keyboard indicator state on connect and focus changes. |
| `session/src/minimized.rs` | Watches the X11 window manager's record of minimized windows. |
| `session/src/resize.rs` | Resize timing, suppression of intermediate layouts and preview expiry. |
| `session/src/status.rs` | Session reports and connection-error classification. |
| `session/src/visibility.rs` | When to pause and resume the output of a hidden desktop. |
| `session/src/keymap.rs` | Physical-key to RDP scan-code mapping. |
| `session/src/keyboard_layout.rs` and `session/src/keyboard_layout/` | Connection-time XKB layout selection on X11 and Wayland. |
| `xtask/src/` | Build, package, source checks, branding and website commands. |
| `xtask/src/notices/` | Dependency graph resolution and upstream notice retrieval. |

Keep state changes in the application layer and I/O in the backend. A failed save
must not replace the current library, change the layout, clear the selection or
open a session with older connection options. The simulated launcher tests can
exercise these failures without starting an RDP process or changing a real library.

Share connection-option state and controls between layouts. Keep reusable pixel
operations independent of the connection bar and dialogs. Avoid making an
abstraction generic unless there are callers that need that flexibility.

Keyring requests must not block the window. Queue credential operations in action
order and return their results through messages. Bind a remembered password to the
profile identifier, destination and account; an edited destination must never reuse
the old account's secret, even if deleting it fails. Ignore stale lookup results
after the user types, cancels, edits or removes the target profile. Serialize host
sharing operations as well: a mode change must not restart sharing while a disable
request is pending.

Opening a settings page reads status without starting the system listener or
requesting administrative access. The logged-in user's desktop and system
Remote Login have independent sign-ins, identities and listeners. Read their
live ports before offering shortcuts. On GNOME 46, use the same D-Bus settings
interface as GNOME Settings. On Debian 12, use the desktop keyring for new
credentials. On Debian 13, pass user-service passwords on standard input and
use the separate configuration service for Remote Login. Keep passwords out of
arguments, debug output, shortcut files and clipboard actions. A locked or
ambiguous keyring cannot be treated as an empty profile.

Check sharing changes on disposable graphical desktops. Exercise an existing
view-only profile as well as fresh setup. Test both services together through
sign-out and restart. After each disconnect confirm that the signed-in session
survived and the same listener can accept another connection.

The launcher supplies the session password over a pipe closed after the last
byte. Do not trim intentional whitespace. The session flag `--no-tls` disables
the legacy TLS-only RDP negotiation option. NLA still uses TLS. The launcher
also passes `--certificate-store` to enable platform checks and remember
explicitly accepted exceptions. Standalone sessions can opt into this same
configuration using `--password-stdin --no-tls --certificate-store <directory>`.
Use a separate directory for tests.

## Rendering contract

The session and the client share a persistent framebuffer. Notifications carry no
pixel data: updates accumulate in the frame until the window takes its dirty area.
Replacing a queued notification must not discard pending pixels.

Acquire compositor buffers before locking the shared framebuffer. Hold its lock
only while inspecting frame state and copying pixels; release it before drawing
overlays, scaling or presenting. Scaled presentation keeps a private source copy
and refreshes its dirty pixels under the lock. Compositor waits and software
filtering must not block the protocol thread.

On X11, drain pending input and redraws before presenting accumulated frame
damage once at the end of the event cycle. A window expose takes priority
and presents the full buffer. Wayland waits for the compositor frame callback.
Frame callbacks can arrive while the compositor still owns the previous
shared-memory buffers. On a Wayland size change, alternate two softbuffer
pools on the same native window. Clear the damage history on each switch
and retire the spare after 150 ms without a size change. During continuous
resizing, measure input latency as well as the time to display each layout.
Visibility changes preserve the current frame and pause remote output where
supported. The first visible draw restores the whole surface. X11 pauses after
a second minimized. Wayland reports nothing through winit, so a new picture that
has waited two seconds for its frame callback counts as hidden, and the callback
resumes output. Never pause before a connection has a picture to come back to.

Damage history tracks both buffer age and desktop/window dimensions. Resizing,
unknown buffer contents and expired history require a full copy. Overlay damage
includes old and new bounds. Text rendering clips against both the logical
surface and the actual backing buffer. Rectangle drawing requires callers to
provide bounds that fit the surface; the bar and modal tests cover tiny windows.

## Static-analysis policy

The application workspace forbids unsafe code and ignored `must_use` results.
Only `dmabuf`, which calls Vulkan directly, may use unsafe code, and Clippy
requires each block there to say why it is sound.
Clippy also rejects debug macros and placeholder implementations, and checks for
unchecked unwraps, explicit panics, redundant clones and avoidable collections.
Tests may panic or unwrap fixture setup; production code must handle runtime
failures. An `expect` is appropriate only for a documented invariant, such as
formatting into a `String`, not an operating-system operation that can fail.

Fix findings at their source. Keep necessary lint exceptions local and explain
the invariant or tool limitation. Avoid blanket allowances and broad dependency
ignore lists. The `md-5` dependency is named `md5` in the manifest to match its Rust
import, so dependency analysis works without hiding it.

Clippy's full pedantic set is useful for exploratory review but is not a blanket
gate: independent sharing options are naturally booleans, and UI event dispatch
can be longer than a numeric threshold. Evaluate those findings against behavior,
ownership and clarity. Passing static checks does not replace reviewing error
paths or testing the application.

## IronRDP changes

The submodule is a separate workspace with its own pinned toolchain, style rules
and CI checks. Read its `AGENTS.md`, `ARCHITECTURE.md` and `STYLE.md` before editing.
Run its relevant tests and `cargo xtask check lints -v` from the submodule.
The application's engine CI job checks this exact pinned revision with fork-wide
formatting and Clippy, then runs the core, extra, UDP and printer test suites.
The standalone UDP check uses `cargo test --locked -p ironrdp-rdpeudp
--no-default-features --lib` so other crates cannot enable `std` for it.
It also runs the standalone graphics, session, audio capture and Tokio UDP tests.
The capture conversion tests use generated samples and require no audio hardware.
It explicitly runs `cargo test -p ironrdp-client --features rustls,all --lib
--locked` as well, since that crate disables automatic library-test discovery.

The shared `ironrdp-autodetect` responder has no I/O; drivers supply timestamps and
the number of bytes received. Preserve its state across activation so a network
measurement is neither reset nor counted twice. Wire/state tests live in
`ironrdp-testsuite-core`; client framebuffer tests live in
`ironrdp-testsuite-extra`. Some library targets disable in-file tests, so verify
that a command actually runs the tests you intend.

If sharing a Cargo target directory between worktrees, check the paths printed by
xtask. Its compiled workspace path can belong to the previous checkout. Rebuild
the xtask package or use a separate target directory before relying on the result.

Publish the fork revision before publishing an application commit that pins it.
Keep live Windows and Wayland validation separate from simulated and loopback
results in [RELEASE-VALIDATION.md](RELEASE-VALIDATION.md).
