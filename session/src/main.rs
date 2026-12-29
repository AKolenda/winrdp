use anyhow::Context as _;
use core::sync::atomic::{AtomicBool, Ordering};
use ironrdp::client::framebuffer::SharedFramebuffer;
use ironrdp::client::output_channel::output_channel;
use ironrdp::client::rdp::RdpClient;
use ironrdp_cfg::PropertySetExt as _;
use ironrdp_daemon::daemon::{self, Daemon};
use ironrdp_propertyset::PropertySet;
use ironrdp_rpc::transport;
use std::sync::Arc;
use tokio::runtime;
use tokio::sync::mpsc;
use tracing::debug;
use winit::dpi::PhysicalSize;
use winit::event_loop::EventLoop;
use winrdp_session::app::{
    App, RpcApp, SessionEvent, ViewerEvent, forward_output, report_display_failure, report_runtime_failure,
    report_startup_failure,
};
use winrdp_session::cli::ViewerConfig;

/// Report a failure that happened before there was a session window, then exit.
///
/// The launcher only ever sees the status file and the log, so an error that
/// stops here has to be published rather than returned: otherwise the window
/// never appears and the launcher can only say the session "closed before the
/// desktop opened" and point at an empty log.
fn startup_failed(error: &anyhow::Error, report: fn(&anyhow::Error) -> i32) -> ! {
    eprintln!("Error: {error:#}");
    let code = report(error);
    proc_exit::Code::from(code).process_exit()
}

/// `?` for the startup path: publish the failure instead of returning it.
macro_rules! starting {
    ($result:expr) => {
        starting!(report_startup_failure, $result)
    };
    ($report:ident, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => startup_failed(&anyhow::Error::from(error), $report),
        }
    };
}

fn main() -> anyhow::Result<()> {
    let cli = starting!(ViewerConfig::parse_args().context("CLI arguments parsing"));

    starting!(setup_logging(cli.log_file()).context("unable to initialize logging"));

    if cli.rpc_mode() {
        return run_rpc(cli).context("RPC server");
    }

    if let Some(dump_path) = cli.dump_rdp().map(ToOwned::to_owned) {
        let config = starting!(cli.into_config().context("configuration"));
        // Dump the effective, secret-stripped PropertySet observed from the built configuration.
        let content = ironrdp_rdpfile::write(config.properties());
        std::fs::write(&dump_path, &content).with_context(|| format!("failed to write {}", dump_path.display()))?;
        return Ok(());
    }

    debug!("Initialize App");
    let event_loop = starting!(
        report_display_failure,
        EventLoop::<SessionEvent>::with_user_event().build()
    );
    let event_loop_proxy = event_loop.create_proxy();
    let launcher_pipe = cli.launcher_pipe();
    let config = starting!(
        cli.with_local_keyboard(&event_loop)
            .with_certificate_prompt(event_loop_proxy.clone())
            .into_config()
            .context("configuration")
    );
    let (output_event_sender, output_event_receiver) = output_channel(64);
    let initial_window_size = PhysicalSize::new(
        u32::from(config.connector().desktop_size.width),
        u32::from(config.connector().desktop_size.height),
    );

    let auto_size = config.properties().desktop_width().ok().flatten().is_none()
        && config.properties().desktop_height().ok().flatten().is_none();
    let scale_override = config.properties().desktop_scale_factor().ok().flatten();

    #[cfg(windows)]
    let enable_smartcard = config.channels().rdpdr.smartcard;
    // Only an established session with a fresh server-issued cookie qualifies.
    // The client retries network failures alone, for up to five minutes. A
    // refused sign-in, an untrusted certificate or a server that ended the
    // session on purpose stops it at once.
    let maximum_attempts = config.properties().get::<i64>("autoreconnect max retries");
    let reconnect = !config.remote_guard_mode().is_enabled()
        && config
            .properties()
            .get::<bool>("autoreconnection enabled")
            .unwrap_or(true)
        && maximum_attempts != Some(0)
        && std::env::var_os("WINRDP_AUTO_RECONNECT").is_none_or(|value| value != "0");
    let frame = SharedFramebuffer::new();
    let mut client = RdpClient::new(config, output_event_sender)
        .with_shared_framebuffer(frame.clone())
        .with_deferred_pictures()
        .with_local_resize_fallback();
    if reconnect {
        // Without a limit of its own, a connection gets the most mstsc allows,
        // which is more than fit in the five minutes.
        client = client.with_auto_reconnect(
            maximum_attempts
                .and_then(|attempts| u32::try_from(attempts).ok())
                .unwrap_or(200),
        );
    }
    #[cfg(windows)]
    let client = attach_windows_rdpdr_backend(client, enable_smartcard)?;
    #[cfg(target_os = "linux")]
    let client = attach_linux_rdpdr_backend(client);
    let input_event_sender = client.input_sender();

    let mut app = starting!(
        report_display_failure,
        App::new(&event_loop, &input_event_sender, frame, initial_window_size).context("unable to initialize App")
    );

    let rt = starting!(
        report_runtime_failure,
        runtime::Builder::new_multi_thread()
            // One remote desktop per process. Keep the channel forwarder and
            // transport tasks runnable without a worker per CPU per window.
            .worker_threads(2)
            .enable_all()
            .build()
            .context("unable to create tokio runtime")
    );

    if launcher_pipe {
        let window = event_loop_proxy.clone();
        // No more data is expected. Both an explicit disconnect and the
        // launcher exiting close the write end. Keep the blocking read
        // outside Tokio so closing this window first never holds up shutdown.
        starting!(
            std::thread::Builder::new()
                .name("launcher-pipe".into())
                .spawn(move || {
                    use std::io::Read as _;
                    let _ = std::io::stdin().lock().read_exact(&mut [0]);
                    let _ = window.send_event(SessionEvent::LauncherClosed);
                })
                .context("unable to monitor the launcher")
        );
    }
    let stopped = event_loop_proxy.clone();
    let forwarder = rt.spawn(forward_output(output_event_receiver, move |event| {
        event_loop_proxy.send_event(event).is_ok()
    }));

    app.start_on_display(auto_size, scale_override, move |width, height, scale| {
        debug!("Start RDP thread");
        let failed = stopped.clone();
        let result = std::thread::Builder::new().name("rdp-session".into()).spawn(move || {
            // Never let a dead session leave a frozen window. Allow the final
            // status to reach winit before dropping the runtime. The client
            // is consumed here and is never reused after an unwind.
            let reported = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                rt.block_on(async {
                    client.with_initial_display(width, height, scale).run().await;
                    tokio::time::timeout(std::time::Duration::from_secs(2), forwarder).await
                })
            }));
            if !matches!(reported, Ok(Ok(Ok(true)))) {
                let _ = stopped.send_event(SessionEvent::EngineStopped);
            }
        });
        if result.is_err() {
            let _ = failed.send_event(SessionEvent::EngineStopped);
        }
    });

    debug!("Run App");
    starting!(report_display_failure, event_loop.run_app(&mut app));

    // A refused or dropped session exits non-zero; the launcher reads the reason
    // from the status file the window wrote before it closed.
    let exit_code = app.exit_code();
    drop(app);
    if exit_code != 0 {
        proc_exit::Code::from(exit_code).process_exit();
    }

    Ok(())
}

fn run_rpc(cli: ViewerConfig) -> anyhow::Result<()> {
    let endpoint = cli
        .rpc_endpoint()
        .map(|value| transport::endpoint_from_string(value.to_owned()))
        .unwrap_or_else(transport::default_endpoint);

    debug!(%endpoint, "Initialize viewer RPC server");
    let event_loop = EventLoop::<ViewerEvent>::with_user_event().build()?;
    let event_loop_proxy = event_loop.create_proxy();
    let (notification_sender, mut notification_receiver) = mpsc::channel(1);
    let daemon = Arc::new(Daemon::with_overlay(PropertySet::new()).with_notification(notification_sender));
    let frame_wakeup = Arc::new(AtomicBool::new(false));

    let runtime = runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("unable to create tokio runtime")?;

    let frame_proxy = event_loop_proxy.clone();
    let frame_wakeup_sender = Arc::clone(&frame_wakeup);
    runtime.spawn(async move {
        while notification_receiver.recv().await.is_some() {
            if !frame_wakeup_sender.swap(true, Ordering::AcqRel)
                && frame_proxy.send_event(ViewerEvent::FrameAvailable).is_err()
            {
                break;
            }
        }
    });

    let server_daemon = Arc::clone(&daemon);
    let server_proxy = event_loop_proxy;
    let server = std::thread::Builder::new()
        .name("ironrdp-viewer-rpc".to_owned())
        .spawn(move || -> anyhow::Result<()> {
            let server_runtime = runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .context("unable to create viewer RPC runtime")?;
            let result = server_runtime.block_on(daemon::serve(endpoint, server_daemon));
            let _ = server_proxy.send_event(ViewerEvent::Shutdown);
            result
        })
        .context("unable to spawn viewer RPC server")?;

    let mut app = RpcApp::new(
        &event_loop,
        Arc::clone(&daemon),
        frame_wakeup,
        PhysicalSize::new(1024, 768),
    )
    .context("unable to initialize App")?;

    debug!("Run viewer RPC App");
    let event_loop_result = event_loop.run_app(&mut app);
    daemon.shutdown();
    let server_result = server
        .join()
        .map_err(|_| anyhow::anyhow!("viewer RPC server thread panicked"))?;

    event_loop_result?;
    server_result?;
    Ok(())
}

/// Attaches the Windows RDPDR backend when smartcard redirection is enabled.
///
/// Drive redirection is not yet exposed on the viewer CLI; smartcard-only sessions use an
/// empty drive list with WinSCard enabled.
#[cfg(windows)]
fn attach_windows_rdpdr_backend(client: RdpClient, enable_smartcard: bool) -> anyhow::Result<RdpClient> {
    if !enable_smartcard {
        return Ok(client);
    }

    let factory = ironrdp_rdpdr_native::WindowsRdpdrBackendFactory::from_drives(Vec::new())
        .map_err(|error| anyhow::anyhow!("invalid smartcard-only rdpdr configuration: {error}"))?
        .with_smartcard(true);
    Ok(client.with_rdpdr_backend_factory(Box::new(factory)))
}

/// Offers a "Win RDP" printer to the session when `WINRDP_PRINTER` is set:
/// `default` sends jobs to the local default printer, a name picks a CUPS
/// destination, and `folder:<dir>` keeps them as PostScript files.
#[cfg(target_os = "linux")]
fn attach_linux_rdpdr_backend(client: RdpClient) -> RdpClient {
    use ironrdp_rdpdr_native::backend::NixRdpdrBackendFactory;
    use ironrdp_rdpdr_native::printer::PrintTarget;

    let Some(target) = std::env::var("WINRDP_PRINTER").ok().filter(|v| !v.trim().is_empty()) else {
        return client;
    };
    let factory = NixRdpdrBackendFactory::new(String::new())
        .with_printer("Win RDP printer".to_owned(), PrintTarget::parse(&target));
    client.with_rdpdr_backend_factory(Box::new(factory))
}

fn setup_logging(log_file: Option<&str>) -> anyhow::Result<()> {
    use tracing::metadata::LevelFilter;
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::prelude::*;

    let env_filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::WARN.into())
        .with_env_var("IRONRDP_LOG")
        .from_env_lossy();

    if let Some(log_file) = log_file {
        let managed = std::env::var_os("WINRDP_ROTATE_LOG").is_some_and(|value| value == "1");
        let file = winrdp_session::logging::SessionLog::open(std::path::Path::new(log_file), managed)
            .with_context(|| format!("couldn't open {log_file}"))?;
        let fmt_layer = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(file))
            .compact();
        tracing_subscriber::registry()
            .with(env_filter)
            .with(fmt_layer)
            .try_init()
            .context("failed to set tracing global subscriber")?;
    } else {
        let fmt_layer = tracing_subscriber::fmt::layer()
            .compact()
            .with_file(true)
            .with_line_number(true)
            .with_thread_ids(true)
            .with_target(false);
        tracing_subscriber::registry()
            .with(env_filter)
            .with(fmt_layer)
            .try_init()
            .context("failed to set tracing global subscriber")?;
    };

    Ok(())
}
