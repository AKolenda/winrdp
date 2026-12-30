#![allow(clippy::print_stderr, clippy::print_stdout)] // allowed in this module only

use core::num::{NonZeroU16, NonZeroU32};
use core::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ironrdp::client::framebuffer::SharedFramebuffer;
use ironrdp::client::output_channel::OutputEventReceiver;
use ironrdp::client::rdp::{AutoReconnectDecision, RdpInputEvent, RdpInputSender, RdpOutputEvent};
use ironrdp_daemon::daemon::{Daemon, ResizeError};
use smallvec::SmallVec;
use tokio::sync::Notify;
use tracing::{debug, error, info, trace, warn};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{self, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy, OwnedDisplayHandle};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};
use winit::window::{Cursor, Window, WindowAttributes};

use crate::damage::{self, Damage, Layout, Rect};
use crate::gpu;
use crate::input::{InputQueue, InputTarget};
use crate::resize::{Resize, Target};
use crate::status::{
    Failure, connect_failure, session_failure, transport_label, write_closed_status, write_disconnect_status,
    write_failure_status, write_reconnecting_status, write_status_file,
};
use crate::visibility::Visibility;

pub use crate::status::{STARTUP_FAILURE_EXIT, report_display_failure, report_runtime_failure, report_startup_failure};

type Surface = softbuffer::Surface<OwnedDisplayHandle, Arc<Window>>;
/// No software surface while the GPU draws the window.
type WindowSurface = (Arc<Window>, Option<Surface>);

const CONNECTION_LIMIT: Duration = Duration::from_secs(30);
/// The client itself gives up an attempt to reconnect that does not get to the sign-in. The
/// sign-in may wait for someone to approve it on a phone, and is not repeated once abandoned.
const RECONNECTION_LIMIT: Duration = Duration::from_secs(120);
/// Keep the spare pair only while resize events keep arriving.
const DRAG_BUFFER_IDLE: Duration = Duration::from_millis(150);

/// The session window also owns any certificate decision during connection.
pub enum SessionEvent {
    Output(RdpOutputEvent, Arc<Notify>),
    Certificate(crate::certificate::Request),
    CertificateExpired,
    /// The window manager minimized the window or brought it back.
    Minimized(bool),
    LauncherClosed,
    EngineStopped,
}

/// Allow at most one output event to wait in winit's unbounded queue.
/// Leave the rest in IronRDP's bounded control queue and replaceable
/// display slots while the window is busy. Acknowledge on dequeue so
/// the next event can arrive while this one is being handled.
pub async fn forward_output(mut receiver: OutputEventReceiver, mut post: impl FnMut(SessionEvent) -> bool) -> bool {
    let dequeued = Arc::new(Notify::new());
    while let Some(event) = receiver.recv().await {
        let terminal = matches!(
            event,
            RdpOutputEvent::Terminated(_) | RdpOutputEvent::ConnectionFailure(_)
        );
        if !post(SessionEvent::Output(event, dequeued.clone())) || terminal {
            return true;
        }
        dequeued.notified().await;
    }
    false
}

/// Events delivered from the viewer-hosted RPC server to the window.
pub enum ViewerEvent {
    FrameAvailable,
    Shutdown,
}

type StartSession = Box<dyn FnOnce(u16, u16, u32)>;

/// A viewer application driven by the RDP client's native output events.
pub struct App {
    inner: RpcApp,
    auto_size: bool,
    start: Option<StartSession>,
    #[cfg_attr(
        not(all(target_os = "linux", feature = "x11")),
        expect(dead_code, reason = "only X11 needs to watch for a minimized window")
    )]
    events: EventLoopProxy<SessionEvent>,
}

/// A viewer application driven by a viewer-hosted RPC daemon.
pub struct RpcApp {
    input_target: InputTarget,
    frame_wakeup: Option<Arc<AtomicBool>>,
    context: softbuffer::Context<OwnedDisplayHandle>,
    initial_window_size: PhysicalSize<u32>,
    initial_scale: u32,
    scale_override: Option<u32>,
    window: Option<WindowSurface>,
    spare: Option<(Surface, Instant)>,
    occluded: bool,
    minimized: bool,
    /// When to pause and resume the desktop's output.
    visibility: Visibility,
    frames: FrameSchedule,
    cursor: crate::cursor::SessionCursor,
    /// The most recent physical size from winit. Querying the server on
    /// every pointer movement or present can cost an X11 round trip.
    window_size: PhysicalSize<u32>,
    /// The remote desktop: written by the RDP session, or by [`Self::update_frame`] for
    /// full frames, and presented from here.
    frame: SharedFramebuffer,
    /// The desktop size as of the last look at `frame`, so pointer input needs no lock.
    /// Zero until the first frame.
    desktop_size: (u16, u16),
    /// What recent presents changed, to bring an older softbuffer buffer up to date.
    history: damage::History,
    /// Source pixels for scaling after releasing the protocol thread's frame lock.
    scaled_frame: Option<damage::FrameCache>,
    /// Whether the last present scaled the desktop, so pointer input maps the same way.
    scaled: bool,
    /// The GPU while another thread opens it.
    gpu_startup: Option<gpu::Startup>,
    /// Draws the window instead of softbuffer once the GPU is ready.
    gpu: Option<gpu::Presenter>,
    /// What the GPU last drew, besides the desktop's pixels.
    gpu_drawn: Option<(Layout, Option<gpu::Picture>, bool)>,
    /// The window areas the connection bar and the close dialog covered in the last present.
    overlays: Damage,
    /// Whether the last present dimmed the desktop for the close dialog.
    dialog_visible: bool,
    input: InputQueue,
    /// What was held down when the connection failed, released once it is back.
    interrupted_input: InputQueue,
    #[cfg(all(target_os = "linux", feature = "x11"))]
    locks: crate::locks::LockKeys,
    resize: Resize,
    link: Link,
    /// Bounds lookup, negotiation, TLS and sign-in together. The certificate
    /// dialog has its own deadline while it waits for a local decision.
    connecting_until: Option<Instant>,
    /// Keyboard modifiers as last reported by winit, for the local shortcuts.
    modifiers: winit::keyboard::ModifiersState,
    /// The mstsc-style connection bar shown in full screen.
    bar: crate::bar::ConnectionBar,
    /// The local certificate exception prompt, while it is up.
    certificate: Option<crate::certificate::Dialog>,
    /// The "disconnect?" dialog, while it is up.
    close_dialog: Option<crate::modal::CloseDialog>,
    /// Last pointer position, for the dialog's click hit-testing.
    pointer: (f64, f64),
    /// The desktop keeps the size it connected with (`WINRDP_KEEP_RESOLUTION=1`): a resized
    /// or full-screen window shows it scaled to fit instead of asking the server to resize.
    keep_resolution: bool,
    /// What the process should exit with once the event loop stops, so a caller
    /// can tell a refused connection from a desktop the user closed.
    exit_code: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    Active,
    // Negotiation can report a new transport before the desktop is ready.
    Reconnecting { transport: Option<(bool, Option<u16>)> },
    Closing { deadline: Instant },
}

impl Link {
    fn close_deadline(self) -> Option<Instant> {
        match self {
            Self::Closing { deadline } => Some(deadline),
            Self::Active | Self::Reconnecting { .. } => None,
        }
    }

    /// How long the window waits for a connection, or for one attempt to reconnect.
    fn connection_limit(self) -> Duration {
        if self.reconnecting() {
            RECONNECTION_LIMIT
        } else {
            CONNECTION_LIMIT
        }
    }

    fn reconnecting(self) -> bool {
        matches!(self, Self::Reconnecting { .. })
    }
}

/// How much of the window a draw presents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Present {
    /// What changed: a new frame area, and the overlays painted over it.
    Changes,
    /// The whole window: a redraw request from the window system or for a changed overlay.
    Everything,
}

/// Let the window system deliver input and redraw requests before taking
/// accumulated damage. X11 reports an exposed window as a redraw too, so a
/// desktop update alone must never turn that into a partial present.
struct FrameSchedule {
    wayland: bool,
    pending: bool,
    buffer_size: Option<PhysicalSize<u32>>,
}

impl FrameSchedule {
    /// A Wayland frame callback allows another commit, but does not
    /// guarantee that the compositor has released either old buffer.
    /// Waiting for release in buffer_mut also blocks input and configure
    /// events. Switch pools when the next draw needs a new size.
    fn replace_buffers(&mut self, size: PhysicalSize<u32>) -> bool {
        self.wayland && self.buffer_size.replace(size).is_some_and(|previous| previous != size)
    }

    /// Only Wayland needs a redraw request to wait for its frame callback.
    fn updated(&mut self) -> bool {
        let was_pending = core::mem::replace(&mut self.pending, true);
        self.wayland && !was_pending
    }

    fn redraw(&mut self) -> Present {
        let frame = core::mem::take(&mut self.pending);
        if self.wayland && frame {
            Present::Changes
        } else {
            Present::Everything
        }
    }

    fn draw_before_wait(&mut self) -> bool {
        !self.wayland && core::mem::take(&mut self.pending)
    }
}

/// What the close dialog made of a window event.
enum DialogOutcome {
    NotShown,
    Consumed,
    Confirm,
    Cancel,
}

/// Which close signal the RDP thread needs.
#[derive(Debug, PartialEq, Eq)]
enum CloseKind {
    /// Cancel a connection attempt outright. The graceful signal is only read
    /// once the session is active, so it cannot end a connect that is still in
    /// flight.
    Cancel,
    /// Ask an active session to shut down over RDP.
    Graceful,
}

/// A window with no desktop drawn in it yet is still connecting.
fn close_kind(has_desktop: bool) -> CloseKind {
    if has_desktop {
        CloseKind::Graceful
    } else {
        CloseKind::Cancel
    }
}

#[expect(clippy::as_conversions, reason = "clamped to the RDP display scale range")]
fn scale_percent(scale: f64) -> u32 {
    (scale * 100.0).round().clamp(100.0, 500.0) as u32
}

/// Where a pointer position in the window lands on the remote desktop.
///
/// A 1:1 presentation uses the original coordinates. Scaled presentations
/// transform input through the fitted area.
fn remote_pointer(position: (f64, f64), desktop: (u16, u16)) -> Option<(u16, u16)> {
    let (x, y) = position;
    if x < 0.0 || y < 0.0 || x >= f64::from(desktop.0) || y >= f64::from(desktop.1) {
        return None;
    }
    #[expect(clippy::as_conversions, reason = "bounded above by the desktop size")]
    Some((x as u16, y as u16))
}

fn desktop_pointer(
    position: (f64, f64),
    window: PhysicalSize<u32>,
    desktop: (u16, u16),
    scaled: bool,
) -> Option<(u16, u16)> {
    if scaled {
        damage::Fit::new(window, desktop)
            .map_or_else(|| remote_pointer(position, desktop), |fit| fit.to_desktop(position))
    } else {
        remote_pointer(position, desktop)
    }
}

fn drag_pointer(
    position: (f64, f64),
    window: PhysicalSize<u32>,
    desktop: (u16, u16),
    scaled: bool,
) -> Option<(u16, u16)> {
    if scaled && let Some(fit) = damage::Fit::new(window, desktop) {
        return Some(fit.drag_position(position));
    }
    let right = f64::from(desktop.0.checked_sub(1)?);
    let bottom = f64::from(desktop.1.checked_sub(1)?);
    remote_pointer((position.0.clamp(0.0, right), position.1.clamp(0.0, bottom)), desktop)
}

fn overlay_damage(
    size: PhysicalSize<u32>,
    current: &Damage,
    previous: &Damage,
    dimmed: bool,
    was_dimmed: bool,
) -> Damage {
    if dimmed != was_dimmed {
        smallvec::smallvec![Rect::covering(size)]
    } else {
        current.iter().chain(previous).copied().collect()
    }
}

/// The desktop-file identity shared with the launcher (`StartupWMClass` in
/// `io.winrdp.Next.desktop`), so the shell shows the Win RDP icon for the
/// session window and groups it with the launcher.
const APP_ID: &str = "winrdp-next";

/// Sets the Wayland `app_id` and the X11 `WM_CLASS` to [`APP_ID`].
fn with_app_identity(attributes: WindowAttributes) -> WindowAttributes {
    // Both extension traits set the same attribute, which winit applies as the
    // Wayland `app_id` or the X11 `WM_CLASS` depending on the backend it picks
    // at run time, so one call through either trait covers both.
    #[cfg(all(target_os = "linux", feature = "wayland"))]
    {
        use winit::platform::wayland::WindowAttributesExtWayland as _;
        attributes.with_name(APP_ID, APP_ID)
    }
    #[cfg(all(target_os = "linux", feature = "x11", not(feature = "wayland")))]
    {
        use winit::platform::x11::WindowAttributesExtX11 as _;
        attributes.with_name(APP_ID, APP_ID)
    }
    #[cfg(not(all(target_os = "linux", any(feature = "wayland", feature = "x11"))))]
    {
        attributes
    }
}

/// The launcher's icon, for X11 window managers and taskbars that take the icon
/// from the window rather than from the desktop file.
fn app_icon() -> Option<winit::window::Icon> {
    static PNG: &[u8] = include_bytes!("../../packaging/icons/64.png");
    let mut decoder = png::Decoder::new(std::io::Cursor::new(PNG));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    buffer.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buffer,
        png::ColorType::Rgb => buffer
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|px| [px[0], px[1], px[2], 0xFF])
            .collect(),
        _ => return None,
    };
    winit::window::Icon::from_rgba(rgba, info.width, info.height).ok()
}

/// The session window title: the saved computer name from the launcher, if any.
fn window_title() -> String {
    std::env::var("WINRDP_TITLE")
        .map(|n| format!("{n} - Win RDP"))
        .unwrap_or_else(|_| "Win RDP".to_owned())
}

impl App {
    /// What the process should exit with once the window is gone: non-zero when
    /// the connection was refused or dropped on an error.
    pub fn exit_code(&self) -> i32 {
        self.inner.exit_code
    }

    /// `frame` is the framebuffer the RDP client was given with
    /// `RdpClient::with_shared_framebuffer`.
    pub fn new(
        event_loop: &EventLoop<SessionEvent>,
        input_event_sender: &RdpInputSender,
        frame: SharedFramebuffer,
        initial_window_size: PhysicalSize<u32>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            auto_size: false,
            start: None,
            events: event_loop.create_proxy(),
            inner: RpcApp::new_inner(
                event_loop,
                InputTarget::Direct(input_event_sender.clone()),
                None,
                frame,
                initial_window_size,
            )?,
        })
    }

    /// Start the direct session once winit knows the monitor and the window's
    /// scale. A later resume must never create a second RDP connection.
    pub fn start_on_display(
        &mut self,
        auto_size: bool,
        scale_override: Option<u32>,
        start: impl FnOnce(u16, u16, u32) + 'static,
    ) {
        self.auto_size = auto_size;
        self.inner.scale_override = scale_override;
        self.start = Some(Box::new(start));
    }
}

impl RpcApp {
    pub fn new(
        event_loop: &EventLoop<ViewerEvent>,
        daemon: Arc<Daemon>,
        frame_wakeup: Arc<AtomicBool>,
        initial_window_size: PhysicalSize<u32>,
    ) -> anyhow::Result<Self> {
        Self::new_inner(
            event_loop,
            InputTarget::Rpc(daemon),
            Some(frame_wakeup),
            SharedFramebuffer::new(),
            initial_window_size,
        )
    }

    fn new_inner<T: 'static>(
        event_loop: &EventLoop<T>,
        input_target: InputTarget,
        frame_wakeup: Option<Arc<AtomicBool>>,
        frame: SharedFramebuffer,
        initial_window_size: PhysicalSize<u32>,
    ) -> anyhow::Result<Self> {
        let context = softbuffer::Context::new(event_loop.owned_display_handle())
            .map_err(|e| anyhow::anyhow!("unable to initialize softbuffer context: {e}"))?;

        let wayland = matches!(event_loop.display_handle()?.as_raw(), RawDisplayHandle::Wayland(_));
        Ok(Self {
            cursor: crate::cursor::SessionCursor::new(matches!(&input_target, InputTarget::Direct(_))),
            input_target,
            frame_wakeup,
            context,
            initial_window_size,
            initial_scale: 100,
            scale_override: None,
            window: None,
            spare: None,
            occluded: false,
            minimized: false,
            visibility: Visibility::default(),
            frames: FrameSchedule {
                wayland,
                pending: false,
                buffer_size: None,
            },
            window_size: initial_window_size,
            frame,
            desktop_size: (0, 0),
            history: damage::History::default(),
            scaled_frame: None,
            scaled: false,
            gpu_startup: gpu::Startup::begin(gpu::Choice::from_env()),
            gpu: None,
            gpu_drawn: None,
            overlays: Damage::new(),
            dialog_visible: false,
            input: InputQueue::default(),
            interrupted_input: InputQueue::default(),
            #[cfg(all(target_os = "linux", feature = "x11"))]
            locks: crate::locks::LockKeys::default(),
            resize: Resize::new(initial_window_size, 100, wayland),
            link: Link::Active,
            connecting_until: None,
            modifiers: winit::keyboard::ModifiersState::empty(),
            bar: crate::bar::ConnectionBar::new(std::env::var("WINRDP_TITLE").unwrap_or_else(|_| "Win RDP".to_owned())),
            certificate: None,
            close_dialog: None,
            pointer: (0.0, 0.0),
            keep_resolution: std::env::var("WINRDP_KEEP_RESOLUTION").is_ok_and(|v| v == "1"),
            exit_code: proc_exit::sysexits::OK.as_raw(),
        })
    }

    fn synchronize_keys(&mut self) {
        #[cfg(all(target_os = "linux", feature = "x11"))]
        if self.link == Link::Active
            && let Some((window, _)) = &self.window
            && window.has_focus()
            && let Some(operation) = self.locks.synchronization(window)
        {
            self.input.send(&self.input_target, [operation]);
        }
    }

    fn send_resize_event(&mut self, now: Instant) {
        // The size at the time the window comes back is the only one that matters.
        if self.hidden() || self.visibility.paused() {
            self.resize.cancel();
            return;
        }
        let Some((window, _)) = &self.window else {
            return;
        };
        let Some(target) = self.resize.ready(now, || window.inner_size()) else {
            return;
        };
        // IronRDP further fits the dimensions to the Display Control limits.
        let width = u16::try_from(target.size.width).unwrap_or(u16::MAX);
        let height = u16::try_from(target.size.height).unwrap_or(u16::MAX);
        let scale_factor = target.scale;
        let full = match &self.input_target {
            InputTarget::Direct(sender) => match sender.try_send(RdpInputEvent::Resize {
                width,
                height,
                scale_factor,
                physical_size: None,
            }) {
                Ok(()) => false,
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => true,
                Err(_) => {
                    warn!("Unable to resize because the RDP session is closed");
                    self.resize.cancel();
                    return;
                }
            },
            InputTarget::Rpc(daemon) => match daemon.try_resize(width, height, scale_factor) {
                Ok(()) => false,
                Err(ResizeError::Full) => true,
                Err(error) => {
                    warn!(?error, "Unable to resize the RPC-backed RDP session");
                    self.resize.cancel();
                    return;
                }
            },
        };
        if full {
            self.resize.retry(now);
        } else {
            self.resize.sent();
        }
    }

    fn update_rpc_frame(&mut self) {
        let InputTarget::Rpc(daemon) = &self.input_target else {
            return;
        };
        let Some((frame, origin)) = daemon.current_frame_with_origin() else {
            return;
        };
        let (Some(width), Some(height)) = (NonZeroU16::new(frame.width), NonZeroU16::new(frame.height)) else {
            return;
        };
        trace!(?width, ?height, "Received RPC-backed image");
        if !self.keep_resolution
            && self.link == Link::Active
            && let Some((window, _)) = &self.window
        {
            let target = Target {
                size: self.window_size,
                scale: self
                    .scale_override
                    .unwrap_or_else(|| scale_percent(window.scale_factor())),
            };
            self.resize.rpc_desktop(
                origin,
                PhysicalSize::new(u32::from(frame.width), u32::from(frame.height)),
                target,
                Instant::now(),
            );
        }
        self.update_frame(frame.pixels, width, height);
    }

    /// Shows a full frame, as the RPC daemon and `RdpOutputEvent::Image` deliver them.
    fn update_frame(&mut self, buffer: Vec<u32>, width: NonZeroU16, height: NonZeroU16) {
        self.frame.lock().replace(buffer, width, height);
        self.frame_available();
    }

    /// When connecting has taken too long. A certificate question stops the clock.
    fn connecting_deadline(&self) -> Option<Instant> {
        self.connecting_until.filter(|_| self.certificate.is_none())
    }

    /// Restarts the clock after a certificate question, unless the session connected meanwhile: the UDP transport can
    /// ask during the session.
    fn restart_connection_limit(&mut self) {
        self.connecting_until = self
            .connecting_until
            .map(|_| Instant::now() + self.link.connection_limit());
    }

    /// Whether a remote desktop has been received yet.
    fn has_desktop(&self) -> bool {
        self.desktop_size != (0, 0)
    }

    /// Whether the window has nothing to draw into.
    fn covered(&self) -> bool {
        self.occluded || self.window_size.width == 0 || self.window_size.height == 0
    }

    fn hidden(&self) -> bool {
        self.minimized || self.covered()
    }

    /// Tells the computer to pause or resume its output, if that is due.
    fn update_output(&mut self, now: Instant) {
        let Some(paused) = self.visibility.update(now) else {
            return;
        };
        if let InputTarget::Direct(sender) = &self.input_target {
            sender.set_output_suppressed(paused);
        }
        if !paused && !self.hidden() {
            self.request_window_size(now);
        }
    }

    fn request_window_size(&mut self, now: Instant) {
        if let Some((window, _)) = &self.window
            && !self.keep_resolution
            && self.link == Link::Active
        {
            let scale = self
                .scale_override
                .unwrap_or_else(|| scale_percent(window.scale_factor()));
            self.resize.request(self.window_size, scale, now);
        }
    }

    fn update_visibility(&mut self, hidden: bool) {
        let now = Instant::now();
        self.visibility.set_hidden(hidden, now);
        self.update_output(now);
        self.frames.pending = false;
        if hidden {
            self.resize.cancel();
            return;
        }
        // A hidden surface can lose its backbuffers. Present the whole current
        // frame immediately, including changes accumulated while hidden.
        self.history = damage::History::default();
        self.request_window_size(now);
        if let Some((window, _)) = &self.window {
            window.request_redraw();
        }
    }

    fn frame_available(&mut self) {
        let now = Instant::now();
        if !self.has_desktop() {
            // A window that opens minimized may not draw the desktop for a long time.
            let frame = self.frame.lock();
            self.desktop_size = (frame.width(), frame.height());
        }
        if self.connecting_until.is_none() {
            self.visibility.ready(now);
        }
        if self.hidden() {
            return;
        }
        let Some((window, _)) = &self.window else {
            return;
        };
        if self.frames.updated() {
            self.visibility.frame_requested(now);
            window.request_redraw();
        }
    }

    fn draw(&mut self, event_loop: &ActiveEventLoop, present: Present) {
        // A restored window can be exposed before it stops counting as minimized.
        if self.covered() {
            return;
        }
        if let Err(error) = self.present_frame(present) {
            error!(%error, "Failed to present the remote desktop");
            write_failure_status(&Failure {
                reason: "display",
                message: "The remote desktop window could not be updated.".to_owned(),
                detail: error.to_string(),
            });
            self.exit_code = proc_exit::sysexits::OS_ERR.as_raw();
            event_loop.exit();
        }
    }

    /// Paints the remote desktop, the connection bar and the close dialog into the window.
    ///
    /// Only what changed is copied and presented, as far as the buffer softbuffer hands out
    /// allows (see [`damage::History`]). During a resize the old frame is fitted to the
    /// new window until the remote pixels arrive or the preview expires.
    fn present_frame(&mut self, present: Present) -> Result<(), softbuffer::SoftBufferError> {
        if self.present_on_gpu(present)? {
            return Ok(());
        }
        let Some((window, surface)) = self.window.as_mut() else {
            return Ok(());
        };
        let surface = match surface {
            Some(surface) => surface,
            None => surface.insert(softbuffer::Surface::new(&self.context, Arc::clone(window))?),
        };
        let started = Instant::now();
        let size = self.window_size;
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };

        // These calls can wait for the compositor or an X11 shared-memory transfer.
        // Acquire the backbuffer before locking the frame so RDP updates can continue.
        if self.frames.replace_buffers(size) {
            // Keep the same native window and Wayland surface. Alternate
            // softbuffer pools during a drag to amortize shared memory setup.
            let next = match self.spare.take() {
                Some((spare, _)) => spare,
                None => softbuffer::Surface::new(&self.context, Arc::clone(window))?,
            };
            self.spare = Some((std::mem::replace(surface, next), started + DRAG_BUFFER_IDLE));
            self.history = damage::History::default();
        }
        surface.resize(width, height)?;
        let mut buffer = surface.buffer_mut()?;
        if let Some(dialog) = &mut self.certificate {
            dialog.paint(&mut buffer, size);
            window.pre_present_notify();
            return buffer.present();
        }

        let fullscreen = window.fullscreen().is_some();
        let bar_shown = fullscreen && (self.link.reconnecting() || self.bar.is_shown());
        let mut overlays = Damage::new();
        if bar_shown {
            let (left, top, width, height) = self.bar.rect(size);
            overlays.extend(
                Rect {
                    x: left as u32,
                    y: top as u32,
                    width: width as u32,
                    height: height as u32,
                }
                .clip(size),
            );
        }
        let dialog_bounds = self
            .close_dialog
            .as_ref()
            .and_then(|_| crate::modal::CloseDialog::bounds(size));
        let dialog_visible = dialog_bounds.is_some();
        overlays.extend(dialog_bounds);
        let mut frame = self.frame.lock();
        self.desktop_size = (frame.width(), frame.height());
        if self.desktop_size == (0, 0) {
            // Clear the local certificate prompt while login completes. An
            // initial present also lets Wayland map the window immediately.
            drop(frame);
            buffer.fill(0x001c2532);
            window.pre_present_notify();
            return buffer.present();
        }
        frame.resolve_pictures();
        let dirty: Damage = frame.take_dirty_regions().map(|dirty| Rect::from(&dirty)).collect();

        // Keep the whole desktop visible when a server ignores or adjusts a
        // resize, or changes its resolution independently. Once the window
        // settles, switch from the drag preview to filtered scaling.
        self.resize.presented(size, self.desktop_size);
        let fit = damage::Fit::new(size, self.desktop_size);
        self.scaled = fit.is_some();
        // An overlay is repainted whole over the frame, and where one was painted last
        // time the frame has to show again.
        let mut changed: Damage = dirty
            .iter()
            .copied()
            .filter_map(|rect| fit.map_or(rect, |fit| fit.to_window(rect)).clip(size))
            .collect();
        changed.extend(overlay_damage(
            size,
            &overlays,
            &self.overlays,
            dialog_visible,
            self.dialog_visible,
        ));

        let layout = Layout {
            window: size,
            desktop: self.desktop_size,
        };
        let plan = self
            .history
            .plan(buffer.age(), layout, &changed, present == Present::Everything);
        // Wayland can coalesce a frame callback with a resize, a local
        // overlay change or the transition from preview to filtered pixels.
        // Only skip a duplicate frame once those changes are accounted for.
        if dirty.is_empty() && plan.present.is_empty() {
            return Ok(());
        }
        let frame_size = (usize::from(self.desktop_size.0), usize::from(self.desktop_size.1));
        if let Some(fit) = fit {
            let cache = self.scaled_frame.get_or_insert_with(damage::FrameCache::default);
            cache.update(frame.pixels(), self.desktop_size, &dirty);
            drop(frame);
            for rect in &plan.copy {
                if !self.resize.preview() {
                    cache.blit_scaled(&mut buffer, size.width as usize, fit, *rect);
                } else {
                    damage::blit_preview(&mut buffer, size.width as usize, cache.pixels(), fit, *rect);
                }
            }
        } else {
            for rect in &plan.copy {
                damage::blit(&mut buffer, size.width as usize, frame.pixels(), frame_size, *rect);
            }
            drop(frame);
            // Updates consumed while drawing 1:1 must not leave a stale scaled copy.
            self.scaled_frame = None;
        }

        if bar_shown {
            self.bar.paint(&mut buffer, size);
        }
        if dialog_visible {
            for rect in &plan.copy {
                crate::drawing::dim_rect(&mut buffer, size.width as usize, *rect);
            }
        }
        if let Some(dialog) = self.close_dialog.as_ref() {
            dialog.paint(&mut buffer, size);
        }
        let rects: SmallVec<[softbuffer::Rect; 4]> =
            plan.present.iter().filter_map(|rect| rect.to_softbuffer()).collect();
        window.pre_present_notify();
        buffer.present_with_damage(&rects)?;
        self.history.record(layout, plan.present);
        self.overlays = overlays;
        self.dialog_visible = dialog_visible;
        self.frame.lock().record_present(started.elapsed());
        Ok(())
    }

    /// Draws the window with the GPU, or returns `false` for software to draw it.
    ///
    /// Software drawing covers the connection attempt. The GPU takes over at the first
    /// desktop frame after it is ready, and gives the window back for good if it fails.
    fn present_on_gpu(&mut self, present: Present) -> Result<bool, softbuffer::SoftBufferError> {
        let desktop = {
            let frame = self.frame.lock();
            (frame.width(), frame.height())
        };
        if self
            .gpu
            .as_ref()
            .is_some_and(|gpu| !gpu.usable(self.window_size, desktop))
        {
            self.leave_gpu()?;
            return Ok(false);
        }
        if !self.draw_on_gpu(present) {
            return Ok(false);
        }
        if self.gpu.as_ref().is_some_and(gpu::Presenter::failed) {
            // Software has to draw this frame, not the next: Wayland sends no callback for a
            // frame that was never presented, so waiting for one would freeze the window.
            self.leave_gpu()?;
            return Ok(false);
        }
        Ok(true)
    }

    fn leave_gpu(&mut self) -> Result<(), softbuffer::SoftBufferError> {
        warn!("Drawing the window in software from now on");
        self.history = damage::History::default();
        let released = self.gpu.take().is_none_or(gpu::Presenter::retire);
        if !released && self.frames.wayland {
            return Err(softbuffer::SoftBufferError::PlatformError(
                Some("the GPU was lost while it was drawing the window".to_owned()),
                None,
            ));
        }
        Ok(())
    }

    fn draw_on_gpu(&mut self, present: Present) -> bool {
        let Some((window, surface)) = self.window.as_mut() else {
            return false;
        };
        let size = self.window_size;
        let started = Instant::now();
        // Read the size alone first: creating the presenter must not hold up the RDP session.
        let desktop = {
            let frame = self.frame.lock();
            (frame.width(), frame.height())
        };
        if self.gpu.is_none() {
            if desktop == (0, 0) || self.certificate.is_some() {
                return false;
            }
            let Some(startup) = self.gpu_startup.take() else {
                return false;
            };
            (self.gpu_startup, self.gpu) = startup.finish(window, desktop);
        }
        let Some(gpu) = &mut self.gpu else {
            return false;
        };
        if surface.take().is_some() {
            // Free the software buffers, which hold several copies of the window.
            self.spare = None;
            self.scaled_frame = None;
            self.gpu_drawn = None;
        }
        let mut frame = self.frame.lock();
        let desktop = (frame.width(), frame.height());
        self.desktop_size = desktop;

        const BACKGROUND: u32 = 0x001c_2532;
        if let Some(dialog) = &mut self.certificate {
            drop(frame);
            let panel = gpu::Overlay::covering(size, |pixels| dialog.paint(pixels, size));
            self.gpu_drawn = None;
            if !gpu.draw(window, size, BACKGROUND, None, &[panel]) {
                window.request_redraw();
            }
            return true;
        }
        if desktop == (0, 0) {
            drop(frame);
            self.gpu_drawn = None;
            if !gpu.draw(window, size, BACKGROUND, None, &[]) {
                window.request_redraw();
            }
            return true;
        }

        let mut pictures = Vec::new();
        let updated = gpu.upload(&mut frame, &mut pictures);
        drop(frame);
        // The session can go on with the next picture while this one is uploaded.
        gpu.convert(&pictures);

        self.resize.presented(size, desktop);
        let fit = damage::Fit::new(size, desktop);
        self.scaled = fit.is_some();
        let bar_shown = window.fullscreen().is_some() && (self.link.reconnecting() || self.bar.is_shown());
        let dialog = self
            .close_dialog
            .as_ref()
            .and_then(|dialog| Some((dialog, crate::modal::CloseDialog::bounds(size)?)));
        let picture = gpu::Picture {
            area: fit.map_or(
                Rect {
                    x: 0,
                    y: 0,
                    width: desktop.0.into(),
                    height: desktop.1.into(),
                },
                damage::Fit::area,
            ),
            filtered: fit.is_some() && !self.resize.preview(),
            dimmed: dialog.is_some(),
        };
        let layout = Layout { window: size, desktop };
        let drawn = Some((layout, Some(picture), bar_shown));
        // A frame callback can arrive with nothing new to show. An overlay may have changed
        // even so, and a full redraw may follow lost window contents.
        let overlaid = bar_shown || dialog.is_some();
        if !updated && present == Present::Changes && !overlaid && self.gpu_drawn == drawn {
            return true;
        }

        let mut overlays: SmallVec<[gpu::Overlay; 2]> = SmallVec::new();
        if bar_shown {
            let (left, top, width, height) = self.bar.rect(size);
            if width != 0 && height != 0 {
                let rect = Rect {
                    x: left as u32,
                    y: top as u32,
                    width: width as u32,
                    height: height as u32,
                };
                // The bar centres itself, so a buffer of its own size holds just the bar.
                let own = PhysicalSize::new(rect.width, rect.height);
                let mut bar = gpu::Overlay::rasterize(rect, own, (0, 0), |pixels| {
                    self.bar.paint(pixels, own);
                });
                bar.dimmed = dialog.is_some();
                overlays.push(bar);
            }
        }
        if let Some((dialog, rect)) = dialog {
            let (own, origin) = crate::modal::CloseDialog::tight();
            overlays.push(gpu::Overlay::rasterize(rect, own, origin, |pixels| {
                dialog.paint(pixels, own);
            }));
        }
        if gpu.draw(window, size, 0, Some(picture), &overlays) {
            self.gpu_drawn = drawn;
            self.frame.lock().record_present(started.elapsed());
        } else {
            self.gpu_drawn = None;
            window.request_redraw();
        }
        true
    }

    /// Leave or enter borderless full screen; the bar and Ctrl+Alt+Enter both land here.
    fn toggle_fullscreen(&mut self) {
        let Some((window, _)) = self.window.as_mut() else {
            return;
        };
        if window.fullscreen().is_some() {
            window.set_fullscreen(None);
            window.set_maximized(false);
        } else {
            window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }
        self.bar.reset();
        self.cursor.use_local(window, false);
        window.request_redraw();
    }

    /// The window's close button and the bar's X land here: ask first, unless
    /// there is no desktop on screen yet to ask over.
    fn request_close(&mut self, event_loop: &ActiveEventLoop) {
        if self.link.close_deadline().is_some() {
            self.finish_close(event_loop);
            return;
        }
        if self.close_dialog.is_some() {
            return;
        }
        if self.link.reconnecting() || !self.has_desktop() {
            self.confirm_close(event_loop);
            return;
        }
        // A window too small for the panel would swallow every event for a dialog
        // nothing can draw, so close directly instead of asking.
        let Some((window, _)) = self.window.as_ref() else {
            self.confirm_close(event_loop);
            return;
        };
        if !crate::modal::CloseDialog::fits(self.window_size) {
            self.confirm_close(event_loop);
            return;
        }
        let computer = std::env::var("WINRDP_TITLE").unwrap_or_else(|_| "this computer".to_owned());
        self.input.release_all(&self.input_target);
        self.cursor.use_local(window, true);
        self.close_dialog = Some(crate::modal::CloseDialog::new(computer));
        window.request_redraw();
    }

    /// Route a window event to the close dialog while it is up. Everything but
    /// resize, redraw, and the dialog's own controls is swallowed so the remote
    /// desktop sees no stray input.
    fn dialog_event(&mut self, event: &WindowEvent) -> DialogOutcome {
        if let WindowEvent::CursorMoved { position, .. } = event {
            self.pointer = (position.x, position.y);
        }
        let Some(dialog) = self.close_dialog.as_mut() else {
            return DialogOutcome::NotShown;
        };
        let Some((window, _)) = self.window.as_ref() else {
            return DialogOutcome::NotShown;
        };
        let size = self.window_size;
        match event {
            WindowEvent::Resized(_)
            | WindowEvent::RedrawRequested
            | WindowEvent::CloseRequested
            | WindowEvent::Destroyed
            | WindowEvent::Focused(_)
            | WindowEvent::ModifiersChanged(_)
            | WindowEvent::Moved(_)
            | WindowEvent::ScaleFactorChanged { .. } => DialogOutcome::NotShown,
            WindowEvent::CursorMoved { position, .. } => {
                if dialog.pointer_moved(size, position.x, position.y) {
                    window.request_redraw();
                }
                DialogOutcome::Consumed
            }
            WindowEvent::MouseInput {
                state: event::ElementState::Pressed,
                button: event::MouseButton::Left,
                ..
            } => match dialog.click(size, self.pointer.0, self.pointer.1) {
                Some(crate::modal::Choice::Disconnect) => DialogOutcome::Confirm,
                Some(crate::modal::Choice::Cancel) => DialogOutcome::Cancel,
                None => DialogOutcome::Consumed,
            },
            WindowEvent::KeyboardInput { event: key, .. } if key.state == event::ElementState::Pressed => {
                match key.physical_key {
                    PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space) => DialogOutcome::Confirm,
                    PhysicalKey::Code(KeyCode::Escape) => DialogOutcome::Cancel,
                    _ => DialogOutcome::Consumed,
                }
            }
            _ => DialogOutcome::Consumed,
        }
    }

    /// Close the session the way the window's close button does.
    fn confirm_close(&mut self, event_loop: &ActiveEventLoop) {
        let kind = close_kind(self.has_desktop() && !self.link.reconnecting());
        // The peer may have stopped reading or lost the disconnect reply.
        // Never let a graceful close keep a dead session window open indefinitely.
        self.link = Link::Closing {
            deadline: Instant::now() + Duration::from_secs(2),
        };
        self.resize.cancel();
        match &self.input_target {
            InputTarget::Direct(input_event_sender) => match kind {
                CloseKind::Cancel => input_event_sender.request_close(),
                CloseKind::Graceful => input_event_sender.request_graceful_close(),
            },
            InputTarget::Rpc(daemon) => {
                let _ = daemon.disconnect();
                daemon.shutdown();
                event_loop.exit();
            }
        }
    }

    fn finish_close(&mut self, event_loop: &ActiveEventLoop) {
        if let InputTarget::Direct(sender) = &self.input_target {
            sender.request_close();
        }
        write_closed_status();
        event_loop.exit();
    }

    fn stop_with_error(&mut self, event_loop: &ActiveEventLoop, reason: &'static str, message: &str) {
        if event_loop.exiting() {
            return;
        }
        if self.link.close_deadline().is_some() {
            self.finish_close(event_loop);
            return;
        }
        if let InputTarget::Direct(sender) = &self.input_target {
            sender.request_close();
        }
        error!("{message}");
        write_failure_status(&Failure {
            reason,
            message: message.to_owned(),
            detail: String::new(),
        });
        self.exit_code = proc_exit::sysexits::PROTOCOL_ERR.as_raw();
        event_loop.exit();
    }

    /// A large preview or compositor wait can take a frame or more. Send
    /// anything already due before entering that work, and check again after.
    fn flush_due(&mut self, now: Instant) {
        if self.input.deadline().is_some_and(|deadline| deadline <= now) {
            self.input.flush(&self.input_target);
        }
        self.send_resize_event(now);
    }

    fn on_about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if let Some(deadline) = self.link.close_deadline() {
            if now >= deadline {
                info!("Closing the session locally after the disconnect deadline");
                self.finish_close(event_loop);
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            }
            return;
        }
        if self.connecting_deadline().is_some_and(|deadline| now >= deadline) {
            let message = format!(
                "The remote desktop did not finish connecting within {} seconds. Try connecting again.",
                self.link.connection_limit().as_secs()
            );
            self.stop_with_error(event_loop, "timeout", &message);
            return;
        }
        self.flush_due(now);
        let now = if self.frames.draw_before_wait() {
            self.draw(event_loop, Present::Changes);
            let after = Instant::now();
            self.flush_due(after);
            after
        } else {
            now
        };
        if self.resize.expire(now)
            && self.scaled
            && let Some((window, _)) = self.window.as_ref()
        {
            // The geometry is unchanged, but the filter now affects every pixel.
            self.history = damage::History::default();
            window.request_redraw();
        }
        if self.bar.tick(now)
            && let Some((window, _)) = self.window.as_ref()
        {
            window.request_redraw();
        }
        if self.spare.as_ref().is_some_and(|(_, deadline)| *deadline <= now) {
            self.spare = None;
        }
        self.update_output(now);
        let next = [
            self.visibility.deadline(),
            self.connecting_deadline(),
            self.spare.as_ref().map(|(_, deadline)| *deadline),
            self.resize.deadline(),
            self.bar.deadline(),
            self.input.deadline(),
        ]
        .into_iter()
        .flatten()
        .min();
        event_loop.set_control_flow(match next {
            Some(deadline) => ControlFlow::WaitUntil(deadline),
            None => ControlFlow::Wait,
        });
    }

    fn on_resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Redundant Resumed events must keep both pools tied to one native window.
        if self.window.is_some() {
            return;
        }
        let fullscreen = std::env::var("WINRDP_FULLSCREEN").is_ok_and(|v| v == "1");
        let window_attributes = WindowAttributes::default()
            .with_title(window_title())
            .with_window_icon(app_icon())
            .with_inner_size(self.initial_window_size)
            .with_fullscreen(fullscreen.then_some(winit::window::Fullscreen::Borderless(None)));
        let window_attributes = with_app_identity(window_attributes);
        match event_loop.create_window(window_attributes) {
            Ok(window) => {
                let window = Arc::new(window);
                window.set_ime_allowed(true);
                self.cursor.apply(&window);
                let surface = match softbuffer::Surface::new(&self.context, Arc::clone(&window)) {
                    Ok(surface) => surface,
                    Err(error) => {
                        error!(%error, "Failed to create the remote desktop surface");
                        self.exit_code = proc_exit::sysexits::OS_ERR.as_raw();
                        event_loop.exit();
                        return;
                    }
                };
                self.window_size = window.inner_size();
                self.window = Some((window, Some(surface)));
            }
            Err(error) => {
                error!(%error, "Failed to create window");
                self.exit_code = proc_exit::sysexits::OS_ERR.as_raw();
                event_loop.exit();
            }
        }
    }

    fn on_window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        let Some(id) = self.window.as_ref().map(|(window, _)| window.id()) else {
            return;
        };
        if window_id != id {
            return;
        }
        // Winit replays keys held in a different window on X11 focus changes.
        // Focus loss below already releases all input we forwarded.
        if matches!(event, WindowEvent::KeyboardInput { is_synthetic: true, .. }) {
            return;
        }
        // Process visibility even while the local confirmation dialog has focus.
        let hidden = self.hidden();
        match &event {
            WindowEvent::Occluded(value) => self.occluded = *value,
            WindowEvent::Resized(size) => self.window_size = *size,
            _ => {}
        }
        if hidden != self.hidden() {
            self.update_visibility(!hidden);
        }
        if let Some(dialog) = &mut self.certificate {
            use crate::certificate::Action;
            match dialog.event(self.window_size, &event) {
                Action::Pass => {}
                Action::Consume => return,
                Action::Redraw => {
                    if let Some((window, _)) = &self.window {
                        window.request_redraw();
                    }
                    return;
                }
                Action::Answer(approved) => {
                    if let Some(dialog) = self.certificate.take() {
                        dialog.answer(approved);
                    }
                    if !approved {
                        self.finish_close(event_loop);
                    } else {
                        self.restart_connection_limit();
                        if let Some((window, _)) = &self.window {
                            self.cursor.use_local(window, false);
                            window.request_redraw();
                        }
                    }
                    return;
                }
            }
        }
        match self.dialog_event(&event) {
            DialogOutcome::NotShown => {}
            DialogOutcome::Consumed => return,
            DialogOutcome::Confirm => {
                self.close_dialog = None;
                self.confirm_close(event_loop);
                return;
            }
            DialogOutcome::Cancel => {
                self.close_dialog = None;
                if let Some((window, _)) = self.window.as_ref() {
                    self.cursor.use_local(window, self.bar.hovered());
                    window.request_redraw();
                }
                return;
            }
        }
        let Some((window, _)) = self.window.as_mut() else {
            return;
        };

        match event {
            WindowEvent::Resized(size) => {
                if self.occluded || size.width == 0 || size.height == 0 {
                    return;
                }
                if self.close_dialog.is_some() && !crate::modal::CloseDialog::fits(size) {
                    self.close_dialog = None;
                    self.cursor.use_local(window, self.bar.hovered());
                }
                // Maximizing from the title bar means "fill the screen": go borderless full
                // screen with the connection bar instead of keeping the desktop's title bar.
                if window.is_maximized() && window.fullscreen().is_none() {
                    window.set_maximized(false);
                    window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
                    self.bar.reset();
                    return;
                }
                if !self.keep_resolution && self.link == Link::Active {
                    self.resize.request(
                        size,
                        self.scale_override
                            .unwrap_or_else(|| scale_percent(window.scale_factor())),
                        Instant::now(),
                    );
                }
                window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.window_size = window.inner_size();
                if !self.keep_resolution && self.link == Link::Active {
                    self.resize.request(
                        self.window_size,
                        self.scale_override.unwrap_or_else(|| scale_percent(scale_factor)),
                        Instant::now(),
                    );
                }
            }
            WindowEvent::CloseRequested => self.request_close(event_loop),
            WindowEvent::DroppedFile(_) => {
                // TODO(#110): File upload
            }
            WindowEvent::KeyboardInput { event, .. }
                if self.modifiers.control_key()
                    && self.modifiers.alt_key()
                    && matches!(
                        event.physical_key,
                        PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter)
                    ) =>
            {
                // Ctrl+Alt+Enter toggles full screen locally, as in mstsc and the launcher.
                if event.state == event::ElementState::Pressed && !event.repeat {
                    self.toggle_fullscreen();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if self.link != Link::Active {
                    if self.link.reconnecting() && event.physical_key == PhysicalKey::Code(KeyCode::Escape) {
                        self.confirm_close(event_loop);
                    }
                    return;
                }
                let Some(key_code) = crate::keymap::physical_key(event.physical_key) else {
                    trace!("Unsupported physical key ignored");
                    return;
                };
                if key_code == KeyCode::Pause {
                    if event.state == event::ElementState::Pressed && !event.repeat {
                        self.input.send(&self.input_target, [ironrdp::input::Operation::Pause]);
                    }
                    return;
                }
                let Some((scancode, release_only)) = crate::keymap::map_key_code(key_code) else {
                    trace!(?key_code, "Unsupported physical key ignored");
                    return;
                };
                let operations: SmallVec<[ironrdp::input::Operation; 2]> = match event.state {
                    event::ElementState::Pressed => {
                        self.input.press_key(&self.input_target, scancode, event.repeat);
                        return;
                    }
                    event::ElementState::Released if release_only => smallvec::smallvec![
                        ironrdp::input::Operation::KeyPressed(scancode),
                        ironrdp::input::Operation::KeyReleased(scancode),
                    ],
                    event::ElementState::Released => {
                        smallvec::smallvec![ironrdp::input::Operation::KeyReleased(scancode)]
                    }
                };

                self.input.send(&self.input_target, operations);
            }

            WindowEvent::Ime(event::Ime::Commit(text)) if self.link == Link::Active => {
                self.input.commit_text(&self.input_target, &text);
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::Focused(true) => self.synchronize_keys(),
            WindowEvent::Focused(false) => {
                self.modifiers = winit::keyboard::ModifiersState::empty();
                // The key-up may be delivered to a different local window after
                // Alt+Tab. Release held inputs so the remote is not left with Ctrl
                // or Alt stuck down when this window regains focus.
                self.input.release_all(&self.input_target);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let win_size = self.window_size;
                // A drag that began on the remote desktop keeps ownership until
                // the actual button release, including at the screen's top edge.
                if window.fullscreen().is_some() && !self.input.dragging() {
                    let (captured, redraw) = self.bar.pointer_moved(win_size, position.x, position.y, Instant::now());
                    if redraw {
                        window.request_redraw();
                    }
                    self.cursor.use_local(window, captured);
                    if captured {
                        // The bar owns the pointer; the remote desktop does not see it.
                        self.input.release_buttons(&self.input_target);
                        return;
                    }
                }
                if self.link != Link::Active {
                    return;
                }
                let map = if self.input.dragging() {
                    drag_pointer
                } else {
                    desktop_pointer
                };
                let on_desktop = map((position.x, position.y), win_size, self.desktop_size, self.scaled);
                let Some((x, y)) = on_desktop else {
                    // Ignore unheld motion over the bars beside the desktop.
                    return;
                };
                self.input.move_pointer(
                    &self.input_target,
                    ironrdp::input::MousePosition { x, y },
                    Instant::now(),
                );
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.link != Link::Active
                    || (window.fullscreen().is_some() && self.bar.is_shown() && self.bar.hovered())
                {
                    return;
                }
                if let Some((x, y)) = desktop_pointer(self.pointer, self.window_size, self.desktop_size, self.scaled) {
                    self.input
                        .wheel(&self.input_target, ironrdp::input::MousePosition { x, y }, delta);
                }
            }
            WindowEvent::MouseInput { state, button, .. }
                if self.bar.is_shown() && self.bar.hovered() && !self.input.dragging() =>
            {
                self.input.release_buttons(&self.input_target);
                if button == event::MouseButton::Left && state == event::ElementState::Pressed {
                    match self.bar.click(Instant::now()) {
                        Some(crate::bar::Hit::Restore) => self.toggle_fullscreen(),
                        Some(crate::bar::Hit::Close) => self.request_close(event_loop),
                        Some(crate::bar::Hit::Pin) => window.request_redraw(),
                        Some(crate::bar::Hit::Body) | None => {}
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if self.link != Link::Active {
                    return;
                }
                let map = if state == event::ElementState::Released && self.input.dragging() {
                    drag_pointer
                } else {
                    desktop_pointer
                };
                let point = map(self.pointer, self.window_size, self.desktop_size, self.scaled);
                if state == event::ElementState::Pressed && point.is_none() {
                    return;
                }
                if state == event::ElementState::Pressed {
                    window.set_ime_cursor_area(
                        PhysicalPosition::new(self.pointer.0, self.pointer.1),
                        PhysicalSize::new(1, 18),
                    );
                }
                let mouse_button = match button {
                    event::MouseButton::Left => ironrdp::input::MouseButton::Left,
                    event::MouseButton::Right => ironrdp::input::MouseButton::Right,
                    event::MouseButton::Middle => ironrdp::input::MouseButton::Middle,
                    event::MouseButton::Back => ironrdp::input::MouseButton::X1,
                    event::MouseButton::Forward => ironrdp::input::MouseButton::X2,
                    event::MouseButton::Other(native_button) => {
                        if let Some(button) = ironrdp::input::MouseButton::from_native_button(native_button) {
                            button
                        } else {
                            return;
                        }
                    }
                };

                let operation = match state {
                    event::ElementState::Pressed => ironrdp::input::Operation::MouseButtonPressed(mouse_button),
                    event::ElementState::Released => ironrdp::input::Operation::MouseButtonReleased(mouse_button),
                };

                // The picture may have changed size since the last cursor event.
                // Release even outside the picture so drags can always end.
                let motion =
                    point.map(|(x, y)| ironrdp::input::Operation::MouseMove(ironrdp::input::MousePosition { x, y }));
                self.input
                    .send(&self.input_target, motion.into_iter().chain([operation]));
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor.use_local(window, false);
                if self.bar.pointer_left(Instant::now()) {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                self.visibility.frame_due();
                self.update_output(Instant::now());
                if self.link.close_deadline().is_none() {
                    self.flush_due(Instant::now());
                }
                let present = self.frames.redraw();
                self.draw(event_loop, present);
            }
            WindowEvent::ActivationTokenDone { .. }
            | WindowEvent::Moved(_)
            | WindowEvent::Destroyed
            | WindowEvent::HoveredFile(_)
            | WindowEvent::HoveredFileCancelled
            | WindowEvent::Ime(_)
            | WindowEvent::CursorEntered { .. }
            | WindowEvent::PinchGesture { .. }
            | WindowEvent::PanGesture { .. }
            | WindowEvent::DoubleTapGesture { .. }
            | WindowEvent::RotationGesture { .. }
            | WindowEvent::TouchpadPressure { .. }
            | WindowEvent::AxisMotion { .. }
            | WindowEvent::Touch(_)
            | WindowEvent::ThemeChanged(_)
            | WindowEvent::Occluded(_) => {
                // ignore
            }
        }
    }

    fn handle_viewer_event(&mut self, event_loop: &ActiveEventLoop, event: ViewerEvent) {
        match event {
            ViewerEvent::FrameAvailable => {
                if let Some(frame_wakeup) = &self.frame_wakeup {
                    frame_wakeup.store(false, Ordering::Release);
                }
                self.update_rpc_frame();
            }
            ViewerEvent::Shutdown => event_loop.exit(),
        }
    }

    fn show_transport(&mut self, reliable_udp: bool, udp_version: Option<u16>) {
        let Some((window, _)) = self.window.as_ref() else {
            return;
        };
        let label = transport_label(reliable_udp, udp_version);
        info!(%label, "Session transport");
        window.set_title(&format!("{} ({label})", window_title()));
        self.bar.set_transport(&label);
        window.request_redraw();
        write_status_file(reliable_udp, udp_version);
    }

    fn handle_output_event(&mut self, event_loop: &ActiveEventLoop, event: RdpOutputEvent) {
        let Some((window, _surface)) = self.window.as_mut() else {
            return;
        };
        match event {
            RdpOutputEvent::ConnectionFailure(_) | RdpOutputEvent::Terminated(_)
                if self.link.close_deadline().is_some() =>
            {
                write_closed_status();
                event_loop.exit();
            }
            RdpOutputEvent::Connected | RdpOutputEvent::AutoReconnected => {
                self.connecting_until = None;
                if self.desktop_size != (0, 0) {
                    // The picture from before is still there to come back to. In a hidden window
                    // the new one joins it without another notification.
                    self.visibility.ready(Instant::now());
                }
                if let Link::Reconnecting { transport } = self.link {
                    info!("RDP session automatically reconnected");
                    self.link = Link::Active;
                    self.resize = Resize::new(self.initial_window_size, self.initial_scale, self.frames.wayland);
                    if !self.keep_resolution {
                        self.resize.request(
                            self.window_size,
                            self.scale_override
                                .unwrap_or_else(|| scale_percent(window.scale_factor())),
                            Instant::now(),
                        );
                    }
                    let (udp, version) = transport.unwrap_or((false, None));
                    self.show_transport(udp, version);
                    // Nothing was sent while reconnecting. The releases stay in the active queue, which sends
                    // them again if the channel is full.
                    self.input = core::mem::take(&mut self.interrupted_input);
                    self.input.release_interrupted(&self.input_target);
                } else {
                    info!("RDP session connected");
                }
                self.synchronize_keys();
            }
            RdpOutputEvent::DesktopSize(size) => {
                // Pointer mapping follows the pixels on screen until the new frame arrives.
                debug!(
                    width = size.width,
                    height = size.height,
                    "Remote desktop size confirmed"
                );
            }
            RdpOutputEvent::MonitorLayout(monitors) => {
                debug!(monitor_count = monitors.len(), "Received remote monitor layout");
            }
            RdpOutputEvent::LoginComplete => info!("RDP login complete"),
            RdpOutputEvent::PostLogonDisplayRedraw => info!("Requested post-logon display redraw"),
            RdpOutputEvent::MalformedBitmapDisplayRedraw => {
                warn!("Requested display redraw after discarding a malformed bitmap update");
            }
            RdpOutputEvent::Image { buffer, width, height } => {
                trace!(width = ?width, height = ?height, "Received image with size");
                self.update_frame(buffer, width, height);
            }
            RdpOutputEvent::FramebufferUpdated => self.frame_available(),
            RdpOutputEvent::ConnectionFailure(error) => {
                error!(?error);
                eprintln!("Connection error: {}", error.report().with_locations());
                // The window never reached a desktop, so the launcher is the only
                // place left to tell the user why.
                let failure = connect_failure(&error);
                info!(reason = failure.reason, message = %failure.message, "Connection refused");
                write_failure_status(&failure);
                self.exit_code = proc_exit::sysexits::PROTOCOL_ERR.as_raw();
                event_loop.exit();
            }
            RdpOutputEvent::Terminated(result) => {
                self.exit_code = match result {
                    Ok(reason) => {
                        println!("Terminated gracefully: {reason}");
                        write_disconnect_status(&reason);
                        proc_exit::sysexits::OK.as_raw()
                    }
                    Err(error) => {
                        error!(?error);
                        eprintln!("Active session error: {}", error.report().with_locations());
                        write_failure_status(&session_failure(self.has_desktop(), error.report().to_string()));
                        proc_exit::sysexits::PROTOCOL_ERR.as_raw()
                    }
                };
                event_loop.exit();
            }
            RdpOutputEvent::PointerHidden => self.cursor.set_remote(window, None),
            RdpOutputEvent::PointerDefault => self.cursor.set_remote(window, Some(Cursor::default())),
            RdpOutputEvent::PointerPosition { x, y } => {
                if self.cursor.local() || self.frames.wayland {
                    return;
                }
                let (x, y) = self
                    .scaled
                    .then(|| damage::Fit::new(self.window_size, self.desktop_size))
                    .flatten()
                    .map_or((u32::from(x), u32::from(y)), |fit| fit.pointer(x, y));
                if let Err(error) = window.set_cursor_position(PhysicalPosition::new(x, y)) {
                    trace!(?error, "Compositor declined the remote pointer position");
                }
            }
            RdpOutputEvent::PointerBitmap(pointer) => self.cursor.bitmap(event_loop, window, pointer),
            RdpOutputEvent::DisplayResizeFallback(reason) => {
                self.visibility.connecting();
                self.connecting_until = Some(Instant::now() + CONNECTION_LIMIT);
                warn!(
                    ?reason,
                    "Reconnecting because dynamic display resize could not complete"
                );
            }
            RdpOutputEvent::AutoReconnecting {
                attempt,
                maximum_attempts,
                response,
                ..
            } => {
                if self.link.close_deadline().is_some() {
                    let _ = response.send(AutoReconnectDecision::Stop);
                    return;
                }
                warn!(attempt, maximum_attempts, "Transport interrupted, reconnecting");
                self.visibility.connecting();
                self.connecting_until = Some(Instant::now() + RECONNECTION_LIMIT);
                // Later attempts leave the window alone, so its close button keeps working under the pointer.
                if !self.link.reconnecting() {
                    self.link = Link::Reconnecting { transport: None };
                    self.interrupted_input = core::mem::take(&mut self.input);
                    self.modifiers = winit::keyboard::ModifiersState::empty();
                    self.resize.cancel();
                    self.close_dialog = None;
                    self.bar.set_transport("Reconnecting");
                    self.bar.reset();
                    window.set_title(&format!("{} (Reconnecting)", window_title()));
                    self.cursor = crate::cursor::SessionCursor::new(true);
                    self.cursor.apply(window);
                    window.request_redraw();
                    write_reconnecting_status();
                }
                let _ = response.send(AutoReconnectDecision::Continue);
            }
            RdpOutputEvent::RailHandshake {
                handshake_ex_flags,
                initialization_message_count,
                queued_execute_count,
            } => {
                debug!(
                    ?handshake_ex_flags,
                    initialization_message_count, queued_execute_count, "RAIL static channel initialized"
                );
            }
            RdpOutputEvent::RailDesktopSynchronized { released_execute_count } => {
                debug!(
                    released_execute_count,
                    "RAIL queued input released after desktop synchronization"
                );
            }
            RdpOutputEvent::RailPostHandshakeQueueReleased { released_execute_count } => {
                debug!(
                    released_execute_count,
                    "RAIL queued input released after handshake fallback"
                );
            }
            RdpOutputEvent::RailExecuteResult(result) => {
                debug!(?result, "RAIL execute completed");
            }
            RdpOutputEvent::RailExecuteFailed { flags, reason, .. } => {
                warn!(flags, ?reason, "RAIL execute could not be processed");
            }
            RdpOutputEvent::RailApplicationId {
                window_id,
                application_id,
                process_id,
                process_image_name,
            } => {
                debug!(
                    window_id,
                    %application_id,
                    ?process_id,
                    ?process_image_name,
                    "RAIL application identity received"
                );
            }
            RdpOutputEvent::RailControl(control) => {
                debug!(?control, "RAIL control received");
            }
            RdpOutputEvent::Transport {
                reliable_udp,
                udp_version,
            } => {
                if let Link::Reconnecting { transport } = &mut self.link {
                    *transport = Some((reliable_udp, udp_version));
                } else if self.link == Link::Active {
                    self.show_transport(reliable_udp, udp_version);
                }
            }
            RdpOutputEvent::WindowingOrders(_) => {}
            // Only sent to a client built with `with_desktop_updates`; the session uses a
            // shared framebuffer instead.
            RdpOutputEvent::DesktopUpdate(_) => {}
            RdpOutputEvent::MonitorLayoutRejected => {
                warn!("The computer rejected the requested monitor layout");
            }
            RdpOutputEvent::ServerRedirected { target } => {
                self.visibility.connecting();
                self.connecting_until
                    .get_or_insert_with(|| Instant::now() + CONNECTION_LIMIT);
                info!(%target, "Redirected to another server");
            }
            RdpOutputEvent::LogonError(info) => debug!(?info, "Logon error reported"),
            RdpOutputEvent::NetworkCharacteristics {
                base_rtt_ms,
                bandwidth_kbps,
                average_rtt_ms,
            } => debug!(base_rtt_ms, bandwidth_kbps, average_rtt_ms, "Network characteristics"),
            // Events for features this window does not offer: RemoteApp windows, touch input and
            // Microsoft Entra sign-in. A dropped sign-in request is reported to the server as
            // cancelled. Listed one by one so that a new event fails the build until it is handled.
            RdpOutputEvent::Authentication { .. }
            | RdpOutputEvent::KeyboardIndicators(_)
            | RdpOutputEvent::KeyboardImeStatus(_)
            | RdpOutputEvent::PlaySound(_)
            | RdpOutputEvent::ServerStatus(_)
            | RdpOutputEvent::ServerInputFlags(_)
            | RdpOutputEvent::RemoteSessionId(_)
            | RdpOutputEvent::WindowSurfaceUpdates(_)
            | RdpOutputEvent::RdpeiInputState(_)
            | RdpOutputEvent::InteractiveEntraAuthRequested(_)
            | RdpOutputEvent::InteractiveEntraAuthCompleted { .. } => {}
        }
    }
}

impl ApplicationHandler<ViewerEvent> for RpcApp {
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.on_about_to_wait(event_loop);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.on_resumed(event_loop);
        // The daemon can publish its first frame before the window exists.
        self.update_rpc_frame();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: winit::window::WindowId, event: WindowEvent) {
        self.on_window_event(event_loop, window_id, event);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: ViewerEvent) {
        self.handle_viewer_event(event_loop, event);
    }
}

impl ApplicationHandler<SessionEvent> for App {
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.on_about_to_wait(event_loop);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let automatic_fullscreen = self.auto_size
            && !self.inner.keep_resolution
            && std::env::var_os("WINRDP_FULLSCREEN").is_some_and(|value| value == "1");
        // On a single display, request the final surface size even before the
        // window manager processes the borderless request. No intermediate
        // 1280x720 configure event should undo our initial desktop on restore.
        if automatic_fullscreen {
            let mut monitors = event_loop.available_monitors();
            if let Some(monitor) = monitors.next()
                && monitors.next().is_none()
            {
                self.inner.initial_window_size = monitor.size();
            }
        }
        self.inner.on_resumed(event_loop);
        let (Some((window, _)), Some(start)) = (self.inner.window.as_ref(), self.start.take()) else {
            return;
        };
        #[cfg(all(target_os = "linux", feature = "x11"))]
        {
            let events = self.events.clone();
            crate::minimized::watch(window, move |minimized| {
                events.send_event(SessionEvent::Minimized(minimized)).is_ok()
            });
        }
        // The compositor can still be processing the full-screen request.
        // Prefer the selected monitor's native dimensions to the temporary window.
        let monitor = if automatic_fullscreen {
            window
                .current_monitor()
                .or_else(|| event_loop.primary_monitor())
                .map(|monitor| monitor.size())
                .or(Some(self.inner.window_size))
        } else {
            None
        };
        let target = Target::initial(
            self.inner.initial_window_size,
            monitor,
            self.auto_size,
            self.inner.keep_resolution,
            self.inner.scale_override,
            scale_percent(window.scale_factor()),
        );
        self.inner.initial_window_size = target.size;
        self.inner.initial_scale = target.scale;
        self.inner.resize = Resize::new(target.size, target.scale, self.inner.frames.wayland);
        let width = u16::try_from(target.size.width).unwrap_or(u16::MAX);
        let height = u16::try_from(target.size.height).unwrap_or(u16::MAX);
        debug!(width, height, scale = target.scale, "Initial remote desktop layout");
        self.inner.connecting_until = Some(Instant::now() + CONNECTION_LIMIT);
        start(width, height, target.scale);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: winit::window::WindowId, event: WindowEvent) {
        self.inner.on_window_event(event_loop, window_id, event);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: SessionEvent) {
        if event_loop.exiting() {
            return;
        }
        match event {
            SessionEvent::Output(event, dequeued) => {
                dequeued.notify_one();
                self.inner.handle_output_event(event_loop, event);
            }
            SessionEvent::Minimized(minimized) => {
                let hidden = self.inner.hidden();
                self.inner.minimized = minimized;
                if hidden != self.inner.hidden() {
                    self.inner.update_visibility(!hidden);
                }
            }
            SessionEvent::LauncherClosed => {
                if self.inner.link.close_deadline().is_none() {
                    if self.inner.has_desktop() && !self.inner.link.reconnecting() {
                        self.inner.confirm_close(event_loop);
                    } else {
                        self.inner.finish_close(event_loop);
                    }
                }
            }
            SessionEvent::EngineStopped => self.inner.stop_with_error(
                event_loop,
                "runtime",
                "The remote desktop engine stopped unexpectedly. Try connecting again.",
            ),
            SessionEvent::Certificate(request) => {
                if let Some((window, _)) = &self.inner.window
                    && self.inner.link.close_deadline().is_none()
                    && self.inner.certificate.is_none()
                {
                    self.inner.certificate = Some(crate::certificate::Dialog::new(request));
                    self.inner.history = damage::History::default();
                    self.inner.cursor.use_local(window, true);
                    window.request_redraw();
                }
            }
            SessionEvent::CertificateExpired => {
                self.inner.certificate = None;
                self.inner.restart_connection_limit();
                if let Some((window, _)) = &self.inner.window {
                    self.inner.cursor.use_local(window, false);
                    window.request_redraw();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CloseKind, FrameSchedule, Link, Present, close_kind, desktop_pointer, overlay_damage, remote_pointer};
    use crate::damage::{Damage, History, Layout, Rect};
    use winit::dpi::PhysicalSize;

    #[test]
    fn a_sign_in_while_reconnecting_has_time_to_be_approved() {
        // Someone has to find the phone, unlock it and approve.
        let approval = std::time::Duration::from_secs(60);
        assert!(approval < Link::Reconnecting { transport: None }.connection_limit());
        assert!(Link::Active.connection_limit() <= approval);
    }

    #[tokio::test]
    async fn a_stalled_window_coalesces_pointer_motion_and_keeps_control_order() {
        use super::{RdpOutputEvent as Output, SessionEvent};
        use ironrdp::client::output_channel::output_channel;
        use ironrdp::session::GracefulDisconnectReason;

        let (engine, receiver) = output_channel(4);
        let (post, mut window) = tokio::sync::mpsc::unbounded_channel();
        let bridge = tokio::spawn(super::forward_output(receiver, move |event| match event {
            SessionEvent::Output(event, ready) => post.send((event, ready)).is_ok(),
            _ => false,
        }));
        engine.try_send(Output::Connected).expect("control queue");
        tokio::task::yield_now().await;
        for x in 1..=20_000 {
            engine
                .try_send(Output::PointerPosition { x, y: 8 })
                .expect("pointer slot");
            if x % 100 == 0 {
                tokio::task::yield_now().await;
            }
        }
        engine.try_send(Output::LoginComplete).expect("control queue");
        tokio::task::yield_now().await;
        assert_eq!(window.len(), 1);
        let (event, ready) = window.try_recv().expect("first event");
        assert!(matches!(event, Output::Connected));
        ready.notify_one();
        let (event, ready) = window.recv().await.expect("control before latest display");
        assert!(matches!(event, Output::LoginComplete));
        ready.notify_one();
        let (event, ready) = window.recv().await.expect("last pointer position");
        assert!(matches!(event, Output::PointerPosition { x: 20_000, y: 8 }));
        engine
            .try_send(Output::Terminated(Ok(GracefulDisconnectReason::UserInitiated)))
            .expect("control queue");
        ready.notify_one();
        let (event, _ready) = window.recv().await.expect("disconnect");
        assert!(matches!(event, Output::Terminated(_)));
        // winit can exit as soon as the terminal event is posted.
        assert!(bridge.await.expect("forwarder"));
    }

    #[test]
    fn x11_expose_absorbs_pending_damage_and_frame_bursts_present_once() {
        let mut schedule = FrameSchedule {
            wayland: false,
            pending: false,
            buffer_size: None,
        };
        assert!(!schedule.updated());
        assert_eq!(schedule.redraw(), Present::Everything);
        assert!(!schedule.draw_before_wait());
        assert!(!schedule.updated());
        assert!(!schedule.updated());
        assert!(schedule.draw_before_wait());
        assert!(!schedule.draw_before_wait());
    }

    #[test]
    fn only_a_new_wayland_buffer_size_retires_the_old_storage() {
        let small = PhysicalSize::new(1024, 768);
        let large = PhysicalSize::new(1280, 960);
        for wayland in [false, true] {
            let mut schedule = FrameSchedule {
                wayland,
                pending: false,
                buffer_size: None,
            };
            assert!(!schedule.replace_buffers(small));
            assert!(!schedule.replace_buffers(small));
            assert_eq!(schedule.replace_buffers(large), wayland);
            assert!(!schedule.replace_buffers(large));
            assert_eq!(schedule.replace_buffers(small), wayland);
        }
    }

    #[test]
    fn wayland_waits_for_one_frame_callback_to_consume_all_damage() {
        let mut schedule = FrameSchedule {
            wayland: true,
            pending: false,
            buffer_size: None,
        };
        assert!(schedule.updated());
        assert!(!schedule.draw_before_wait());
        assert!(!schedule.updated());
        assert_eq!(schedule.redraw(), Present::Changes);
        assert!(!schedule.draw_before_wait());
        assert_eq!(schedule.redraw(), Present::Everything);
        assert!(schedule.updated());
    }

    #[test]
    fn closing_before_the_desktop_arrives_cancels_the_connection_attempt() {
        assert_eq!(close_kind(false), CloseKind::Cancel);
        assert_eq!(close_kind(true), CloseKind::Graceful);
    }

    #[test]
    fn the_pointer_maps_onto_the_desktop_the_same_way_the_frame_is_drawn() {
        // 1:1 from the top-left, exactly as draw() blits the frame.
        assert_eq!(remote_pointer((0.0, 0.0), (1280, 720)), Some((0, 0)));
        assert_eq!(remote_pointer((640.9, 360.2), (1280, 720)), Some((640, 360)));
        // A window wider than the desktop pads the rest black; that is not the desktop.
        assert_eq!(remote_pointer((1400.0, 100.0), (1280, 720)), None);
        assert_eq!(remote_pointer((100.0, 800.0), (1280, 720)), None);
        assert_eq!(remote_pointer((1280.0, 719.0), (1280, 720)), None);
        assert_eq!(remote_pointer((-1.0, 10.0), (1280, 720)), None);
        // A window smaller than the desktop clips the frame; every position is on it.
        assert_eq!(remote_pointer((799.0, 599.0), (1280, 720)), Some((799, 599)));
    }

    #[test]
    fn dragging_outside_the_window_hits_the_screen_edge_even_before_button_release() {
        let window = PhysicalSize::new(1280, 800);
        let point = (1300.0, -4.0);
        assert_eq!(super::drag_pointer(point, window, (1280, 800), false), Some((1279, 0)));
        assert_eq!(super::drag_pointer(point, window, (1920, 1080), true), Some((1919, 0)));
        assert_eq!(super::drag_pointer(point, window, (0, 0), false), None);
        assert_eq!(desktop_pointer(point, window, (1920, 1080), true), None);
    }

    #[test]
    fn clicks_and_wheels_have_no_remote_target_in_letterboxing_or_padding() {
        let window = PhysicalSize::new(1600, 1200);
        assert_eq!(desktop_pointer((800.0, 20.0), window, (1920, 1080), true), None);
        assert_eq!(
            desktop_pointer((800.0, 600.0), window, (1920, 1080), true),
            Some((960, 540))
        );
        assert_eq!(desktop_pointer((1500.0, 800.0), window, (1280, 720), false), None);
    }

    #[test]
    fn a_single_padding_column_rejects_clicks_but_keeps_a_drag_on_the_last_pixel() {
        let desktop = (1280, 720);
        let window = PhysicalSize::new(1281, 720);
        let scaled = crate::damage::Fit::new(window, desktop).is_some();
        assert_eq!(
            desktop_pointer((1279.5, 20.0), window, desktop, scaled),
            Some((1279, 20))
        );
        assert_eq!(desktop_pointer((1280.5, 20.0), window, desktop, scaled), None);
        assert_eq!(
            super::drag_pointer((1280.5, 20.0), window, desktop, scaled),
            Some((1279, 20))
        );
    }

    #[test]
    fn modal_transitions_repaint_the_desktop_and_steady_updates_only_the_panel() {
        let size = PhysicalSize::new(1280, 720);
        let layout = Layout {
            window: size,
            desktop: (1280, 720),
        };
        let whole = Rect::covering(size);
        let panel = smallvec::smallvec![crate::modal::CloseDialog::bounds(size).expect("the panel fits")];
        let empty = Damage::new();
        let show = overlay_damage(size, &panel, &empty, true, false);
        assert_eq!(show.as_slice(), &[whole]);
        let steady = overlay_damage(size, &panel, &panel, true, true);
        assert!(!steady.is_empty());
        assert!(steady.iter().all(|rect| *rect == panel[0]));
        let hide = overlay_damage(size, &empty, &panel, false, true);
        assert_eq!(hide.as_slice(), &[whole]);

        let mut history = History::default();
        history.record(layout, show);
        history.record(layout, steady);
        let hiding = history.plan(2, layout, &hide, false);
        assert_eq!(hiding.copy.as_slice(), &[whole]);
        history.record(layout, hiding.present);
        // The other compositor buffer must also lose its old dimming.
        assert_eq!(history.plan(2, layout, &empty, false).copy.as_slice(), &[whole]);
    }
}
