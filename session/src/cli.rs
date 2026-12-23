#![allow(clippy::print_stdout, clippy::print_stderr)]

use core::time::Duration;
use std::path::PathBuf;

use anyhow::Context as _;
use clap::Parser;
use clap::clap_derive::ValueEnum;
use ironrdp::client::config::{
    AudioQualityMode, ClipboardType as ResolvedClipboardType, Config, ConfigBuilder, Destination, DvcProxyInfo,
    MissingField, TransportKind, UdpVersion, VmConnectMode,
};
use ironrdp::client::h264::H264DecoderFactory;
use ironrdp::pdu::rdp::capability_sets::{MajorPlatformType, client_codecs_capabilities};
use ironrdp_cfg::PropertySetExt as _;
use tap::prelude::*;
use url::Url;

/// CLI selection for the clipboard backend.
///
/// Maps directly into the library's [`ResolvedClipboardType`] when the typed [`Config`] is built.
#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum ClipboardType {
    /// Enable clipboard redirection (use the best available backend).
    Enable,
    /// Disable clipboard redirection entirely.
    Disable,
    /// Use a stub clipboard backend (for testing or headless usage).
    Stub,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum KeyboardType {
    IbmPcXt,
    OlivettiIco,
    IbmPcAt,
    IbmEnhanced,
    Nokia1050,
    Nokia9140,
    Japanese,
}

impl KeyboardType {
    fn into_pdu(self) -> ironrdp::pdu::gcc::KeyboardType {
        match self {
            KeyboardType::IbmEnhanced => ironrdp::pdu::gcc::KeyboardType::IBM_ENHANCED,
            KeyboardType::IbmPcAt => ironrdp::pdu::gcc::KeyboardType::IBM_PC_AT,
            KeyboardType::IbmPcXt => ironrdp::pdu::gcc::KeyboardType::IBM_PC_XT,
            KeyboardType::OlivettiIco => ironrdp::pdu::gcc::KeyboardType::OLIVETTI_ICO,
            KeyboardType::Nokia1050 => ironrdp::pdu::gcc::KeyboardType::NOKIA_1050,
            KeyboardType::Nokia9140 => ironrdp::pdu::gcc::KeyboardType::NOKIA_9140,
            KeyboardType::Japanese => ironrdp::pdu::gcc::KeyboardType::JAPANESE,
        }
    }
}

/// Devolutions IronRDP viewer
#[derive(Parser, Debug)]
#[clap(author = "Devolutions", about = "Devolutions-IronRDP viewer")]
#[clap(version, long_about = None)]
struct Args {
    /// A file with IronRDP viewer logs
    #[clap(short, long, value_parser)]
    log_file: Option<String>,

    /// Run as a visible GUI host for the IronRDP local RPC protocol.
    #[clap(long)]
    rpc: bool,

    /// Override the agent-compatible RPC endpoint (defaults to the per-user agent endpoint).
    #[clap(long, requires = "rpc")]
    rpc_endpoint: Option<String>,

    #[clap(long, value_parser)]
    gw_endpoint: Option<String>,
    #[clap(long, value_parser)]
    gw_user: Option<String>,
    #[clap(long, value_parser)]
    gw_pass: Option<String>,

    /// An address on which the client will connect.
    #[clap(env = "RDP_HOSTNAME", value_parser = parse_destination)]
    destination: Option<Destination>,

    /// Path to a .rdp file to read the configuration from.
    #[clap(long)]
    rdp_file: Option<PathBuf>,

    /// A target RDP server user name
    #[clap(short, long, env = "RDP_USERNAME")]
    username: Option<String>,

    /// An optional target RDP server domain name
    #[clap(short, long)]
    domain: Option<String>,

    /// A target RDP server user password
    #[clap(short, long, env = "RDP_PASSWORD", hide_env_values = true)]
    password: Option<String>,

    /// Read a single UTF-8 password from standard input up to EOF.
    #[clap(long, conflicts_with_all = ["password", "rpc", "dump_rdp"])]
    password_stdin: bool,

    /// The launcher frames the password with a two-byte length and keeps
    /// stdin open for the lifetime of the connection.
    #[clap(long, requires = "password_stdin", hide = true)]
    launcher_pipe: bool,

    /// Check the server certificate and store explicitly approved exceptions here.
    #[clap(long, value_name = "DIRECTORY", conflicts_with_all = ["rpc", "dump_rdp"])]
    certificate_store: Option<PathBuf>,

    /// Proxy URL to connect to for the RDCleanPath
    ///
    /// The accompanying token may be supplied via `--rdcleanpath-token` or entered interactively.
    #[clap(long)]
    rdcleanpath_url: Option<Url>,

    /// Authentication token to insert in the RDCleanPath packet
    #[clap(long, requires("rdcleanpath_url"))]
    rdcleanpath_token: Option<String>,

    /// Connect to a Hyper-V VM console instead of an RDP host, by VM ID (`Get-VM | Select Id`).
    ///
    /// The destination is the Hyper-V host, which listens on port 2179. TLS and CredSSP are
    /// required (do not combine with `--no-tls` / `--no-credssp`). Not supported with
    /// `--gw-endpoint` / RDCleanPath until those transports can target port 2179.
    #[clap(long, value_name = "VM_ID")]
    vmconnect: Option<String>,

    /// Use the Hyper-V basic console instead of Enhanced Session mode.
    #[clap(long, requires = "vmconnect")]
    vmconnect_basic: bool,

    /// Authenticate the Hyper-V host with the current Windows logon token.
    #[cfg(windows)]
    #[clap(long, requires = "vmconnect")]
    vmconnect_current_user: bool,

    /// The keyboard type
    #[clap(long, value_enum, default_value_t = KeyboardType::IbmEnhanced)]
    keyboard_type: KeyboardType,

    /// Windows input locale ID in hex. Auto-detect by default, or use 0 for the remote default.
    #[clap(long, env = "WINRDP_KEYBOARD_LAYOUT", value_parser = crate::keyboard_layout::parse)]
    keyboard_layout: Option<u32>,

    /// The keyboard subtype (an original equipment manufacturer-dependent value)
    #[clap(long, default_value_t = 0)]
    keyboard_subtype: u32,

    /// The number of function keys on the keyboard
    #[clap(long, default_value_t = 12)]
    keyboard_functional_keys_count: u32,

    /// The input method editor (IME) file name associated with the active input locale
    #[clap(long, default_value_t = String::from(""))]
    ime_file_name: String,

    /// Contains a value that uniquely identifies the client
    #[clap(long, default_value_t = String::from(""))]
    dig_product_id: String,

    /// Scaling factor for desktop applications, percentage (value between 100 and 500)
    #[clap(long, value_parser = clap::value_parser!(u32).range(100..=500))]
    scale_desktop: Option<u32>,

    /// Desired desktop width for the RDP session
    #[clap(long, value_parser = clap::value_parser!(u16).range(1..=8192))]
    desktop_width: Option<u16>,

    /// Desired desktop height for the RDP session
    #[clap(long, value_parser = clap::value_parser!(u16).range(1..=8192))]
    desktop_height: Option<u16>,

    /// Set required color depth. Currently only 32 and 16 bit color depths are supported
    #[clap(long)]
    color_depth: Option<u32>,

    /// Ignore mouse pointer messages sent by the server. Increases performance when enabled, as the
    /// client could skip costly software rendering of the pointer with alpha blending
    #[clap(long)]
    no_server_pointer: bool,

    /// Automatically logon to the server by passing the INFO_AUTOLOGON flag
    ///
    /// This flag is ignored if CredSSP authentication is used.
    /// You can use `--no-credssp` to ensure it's not.
    #[clap(long)]
    autologon: bool,

    /// Disable TLS + Graphical login (legacy authentication method)
    ///
    /// Disabling this in order to enforce usage of CredSSP (NLA) is recommended.
    #[clap(long)]
    no_tls: bool,

    /// Disable TLS + Network Level Authentication (NLA) using CredSSP
    ///
    /// NLA is used to authenticates RDP clients and servers before sending credentials over the network.
    /// It's not recommended to disable this.
    #[clap(long, alias = "no-nla")]
    no_credssp: bool,

    /// The clipboard type
    #[clap(long, value_enum, default_value_t = ClipboardType::Enable)]
    clipboard_type: ClipboardType,

    /// Enable native MS-RDPEWA WebAuthn redirection (Windows Hello / security keys).
    ///
    /// Defaults to the `.rdp` `redirectwebauthn` value when present, otherwise enabled on
    /// Windows builds that include the client `webauthn` feature.
    #[clap(long, action = clap::ArgAction::SetTrue, overrides_with = "no_webauthn")]
    webauthn: bool,

    /// Disable native MS-RDPEWA WebAuthn redirection.
    #[clap(long = "no-webauthn", action = clap::ArgAction::SetTrue, overrides_with = "webauthn")]
    no_webauthn: bool,

    /// Disable remote audio playback on this computer.
    #[clap(long)]
    audio_disable: bool,

    /// Local playback device name or ID. Omit to follow the system default.
    #[clap(long)]
    audio_output_device: Option<String>,

    /// Local recording device name or ID. This option does not enable microphone sharing.
    #[clap(long)]
    audio_input_device: Option<String>,

    /// Playback buffer in milliseconds, from 20 to 2000. Defaults to 50 unless the .rdp file sets it.
    #[clap(long, value_parser = clap::value_parser!(u64).range(20..=2000))]
    audio_latency_ms: Option<u64>,

    /// Allow a compatible server to list and select devices for the enabled audio directions.
    /// To share multiple microphones, also pass --microphone, even if a .rdp file enables capture.
    #[clap(long)]
    multiple_audio_devices: bool,

    /// Audio input (microphone)
    ///
    /// Enables the AUDIO_INPUT (MS-RDPEAI) dynamic virtual channel so the local microphone is
    /// redirected to the remote session. Disabled by default.
    #[clap(long)]
    microphone: bool,

    /// The bitmap codecs to use (remotefx:on, ...)
    #[clap(long, num_args = 1.., value_delimiter = ',')]
    codecs: Vec<String>,

    /// Disable bulk compression support.
    ///
    /// By default the client advertises support for bulk compression and the
    /// server may send compressed PDUs. Pass `--no-compression` to disable it.
    /// When not specified, the value from the `.rdp` file is used (if present),
    /// otherwise compression is enabled by default.
    #[clap(long)]
    no_compression: bool,

    /// Bulk compression level to negotiate with the server.
    ///
    /// Valid values:
    ///   0 — MPPC with 8 KB history (RDP 4.0)
    ///   1 — MPPC with 64 KB history (RDP 5.0)
    ///   2 — NCRUSH (RDP 6.0)
    ///   3 — XCRUSH (RDP 6.1)
    #[clap(long, value_parser = clap::value_parser!(u32).range(0..=3))]
    compression_level: Option<u32>,

    /// Prevents session locking by injecting fake mouse movement events when
    /// the connection is idle (interval in minutes)
    #[clap(long)]
    prevent_session_lock: Option<u32>,

    /// Add DVC channel named pipe proxy
    ///
    /// The format is `<name>=<pipe>`, e.g., `ChannelName=PipeName` where `ChannelName` is the name of the channel,
    /// and `PipeName` is the name of the named pipe to connect to (without OS-specific prefix).
    /// `<pipe>` will automatically be prefixed with `\\.\pipe\` on Windows.
    #[clap(long)]
    dvc_proxy: Vec<DvcProxyInfo>,
    /// Load a DVC client plugin DLL (Windows only).
    ///
    /// Path to a DVC plugin DLL that exports VirtualChannelGetInstance.
    /// Example: C:\Windows\System32\webauthn.dll
    #[cfg(windows)]
    #[clap(long)]
    dvc_plugin: Vec<PathBuf>,

    /// Write the effective PropertySet (merged .rdp file and CLI overrides) to the given path and exit.
    ///
    /// The output is a standard `.rdp` file that can be used as a starting point for customisation
    /// or passed back via `--rdp-file` on the next invocation.
    #[clap(long)]
    dump_rdp: Option<PathBuf>,

    /// Enable Windows WinSCard smartcard redirection (sets `ironrdp_smartcard`).
    ///
    /// On Windows this attaches the native RDPDR backend so smartcard IRPs complete via WinSCard.
    /// Ignored on other platforms except for the property value itself.
    #[clap(long)]
    smartcard: bool,
}

/// Result of parsing CLI args + loading the `.rdp` file: a configured [`ConfigBuilder`] plus the
/// CLI-only settings that cannot live on the builder.
///
/// Call [`ViewerConfig::into_config`] to resolve the remaining required fields (interactive prompts
/// + frontend-derived client identity) and build the strongly-typed [`Config`].
pub struct ViewerConfig {
    builder: ConfigBuilder,
    launcher_pipe: bool,
    certificate_store: Option<PathBuf>,
    keyboard_layout: Option<u32>,

    // CLI-only settings that are not representable as `.rdp` file properties.
    log_file: Option<String>,
    dump_rdp: Option<PathBuf>,
    rpc: bool,
    rpc_endpoint: Option<String>,
}

// The launcher accepts bracketed IPv6 addresses with or without a port.
// IronRDP already accepts an unbracketed literal or a full socket address.
fn parse_destination(input: &str) -> anyhow::Result<Destination> {
    let address = input.trim();
    if let Some(host) = address.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let ip = host
            .parse::<std::net::Ipv6Addr>()
            .context("invalid bracketed IPv6 address")?;
        return Destination::new(ip.to_string());
    }
    Destination::new(address)
}

fn read_password(input: impl std::io::Read) -> anyhow::Result<String> {
    use std::io::Read as _;
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    input.take(4097).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        !bytes.is_empty() && bytes.len() <= 4096 && !bytes.contains(&0),
        "invalid password length or character"
    );
    Ok(std::str::from_utf8(&bytes)
        .context("expected a UTF-8 password")?
        .to_owned())
}

fn read_launcher_password(mut input: impl std::io::Read) -> anyhow::Result<String> {
    let mut prefix = [0; 2];
    input.read_exact(&mut prefix)?;
    let length = u16::from_be_bytes(prefix);
    anyhow::ensure!((1..=4096).contains(&length), "invalid password length");
    let password = read_password(input.take(u64::from(length)))?;
    anyhow::ensure!(password.len() == usize::from(length), "incomplete launcher input");
    Ok(password)
}

impl ViewerConfig {
    pub fn parse_args() -> anyhow::Result<Self> {
        Self::parse_from(std::env::args_os())
    }

    pub fn parse_from<I, T>(args: I) -> anyhow::Result<Self>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        // `parse_from` exits the process itself, which would bypass the status file
        // the launcher reads. `--help` and `--version` still arrive here as errors
        // and are printed the way clap would have printed them.
        let mut args = match Args::try_parse_from(args) {
            Ok(args) => args,
            Err(error) if !error.use_stderr() => error.exit(),
            Err(error) => return Err(anyhow::Error::new(error).context("command line")),
        };

        let launcher_pipe = args.launcher_pipe;
        if launcher_pipe {
            args.password = Some(read_launcher_password(std::io::stdin().lock())?);
        } else if args.password_stdin {
            args.password = Some(read_password(std::io::stdin().lock())?);
        }
        let certificate_store = args.certificate_store.take();
        let mut properties = ironrdp_propertyset::PropertySet::new();

        if let Some(rdp_file) = &args.rdp_file {
            let input =
                std::fs::read_to_string(rdp_file).with_context(|| format!("failed to read {}", rdp_file.display()))?;

            if let Err(errors) = ironrdp_rdpfile::load(&mut properties, &input) {
                for error in &errors {
                    eprintln!("Warning: skipped entry in {}: {error}", rdp_file.display());
                }
            }
        }

        let log_file = args.log_file.clone();
        let dump_rdp = args.dump_rdp.clone();

        if args.rpc {
            if args.rdp_file.is_some() || dump_rdp.is_some() {
                anyhow::bail!("--rpc cannot be combined with --rdp-file or --dump-rdp");
            }
            return Ok(Self {
                builder: ConfigBuilder::new(),
                launcher_pipe: false,
                certificate_store: None,
                keyboard_layout: None,
                log_file,
                dump_rdp: None,
                rpc: true,
                rpc_endpoint: args.rpc_endpoint,
            });
        }

        // An H.264 decoder also makes the client accept Windows' separate video channels, which this
        // window has never presented. Without them, video stays in the graphics pipeline.
        properties.insert("videoplaybackmode", 0);

        // The library overlays everything expressible as a `.rdp` property: destination, credentials,
        // transport, channels, desktop size, audio, DVC proxies, etc.
        let builder = ConfigBuilder::from_property_set(&properties)?;
        // The launcher picks the transport options through the environment: IRONRDP_UDP=1
        // turns on reliable RDP-UDP, IRONRDP_UDP_OFFER=1|2|3 is the highest RDP-UDP version
        // offered, and IRONRDP_EGFX=1 advertises the graphics pipeline.
        let env_on = |name: &str| std::env::var_os(name).is_some_and(|v| v == "1");
        let mut builder = builder
            // Fall through to the next resolved address if this one never answers.
            .with_tcp_connect_attempt_timeout(Duration::from_secs(8))
            .with_udp_transport(env_on("IRONRDP_UDP"))
            .with_graphics_pipeline(env_on("IRONRDP_EGFX"));
        // The GPU decodes H.264 when it can, and the bundled OpenH264 otherwise.
        match std::env::var("WINRDP_H264").as_deref() {
            Ok("0") => builder = builder.with_h264_decoder(None),
            Ok("software") => builder = builder.with_h264_decoder(Some(H264DecoderFactory::openh264())),
            _ => {}
        }
        if args.audio_latency_ms.is_none()
            && properties
                .get::<i64>(ironrdp::client::audio::LATENCY_PROPERTY)
                .is_none()
        {
            builder = builder.with_audio_latency(Duration::from_millis(50));
        }
        // Left to its own choice, Windows may send compressed mono even to a PC nearby.
        if properties.get::<i64>("audioqualitymode").is_none() {
            builder = builder.with_audio_quality_mode(AudioQualityMode::High);
        }
        match std::env::var("IRONRDP_UDP_OFFER").as_deref() {
            Ok("1") => builder = builder.with_udp_offer_version(UdpVersion::V1),
            Ok("2") => builder = builder.with_udp_offer_version(UdpVersion::V2),
            Ok("3") => builder = builder.with_udp_offer_version(UdpVersion::V3),
            _ => {}
        }

        // Whether the `.rdp` file requested clipboard redirection; the CLI `--clipboard-type` is
        // resolved against this when applied below.
        let redirect_clipboard = properties.redirect_clipboard().unwrap_or(true);
        let redirect_webauthn = properties.redirect_webauthn().unwrap_or(true);
        // Opt-in only: the client feature default for smartcard is `true`, which must not silently
        // attach a WinSCard backend. Require CLI `--smartcard` or an explicit property.
        let enable_smartcard = args.smartcard || properties.enable_smartcard().unwrap_or(false);

        // CLI arguments take precedence: apply them on top of the `.rdp`-derived builder.
        let keyboard_layout = args.keyboard_layout;
        let mut builder = apply_cli_to_builder(builder, args, redirect_clipboard, redirect_webauthn);
        builder = if enable_smartcard {
            builder.with_rdpdr(true).with_smartcard(true)
        } else {
            builder.with_smartcard(false)
        };

        Ok(Self {
            builder,
            launcher_pipe,
            certificate_store,
            keyboard_layout,
            log_file,
            dump_rdp,
            rpc: false,
            rpc_endpoint: None,
        })
    }

    /// Only sessions started with the launcher's private pipe watch for its closure.
    pub fn launcher_pipe(&self) -> bool {
        self.launcher_pipe
    }

    /// Detect a layout only for an interactive connection without an explicit preference.
    pub fn with_local_keyboard(mut self, event_loop: &winit::event_loop::EventLoop<crate::app::SessionEvent>) -> Self {
        self.keyboard_layout = self
            .keyboard_layout
            .or_else(|| crate::keyboard_layout::detect(event_loop));
        self
    }

    /// Install the window prompt before any network authentication can run.
    pub fn with_certificate_prompt(
        mut self,
        proxy: winit::event_loop::EventLoopProxy<crate::app::SessionEvent>,
    ) -> Self {
        if let Some(directory) = self.certificate_store.take() {
            let check = crate::certificate::verifier(directory, proxy);
            self.builder = self
                .builder
                .with_certificate_validation_callback(std::sync::Arc::new(check));
        }
        self
    }

    pub fn into_config(self) -> anyhow::Result<Config> {
        anyhow::ensure!(
            self.certificate_store.is_none(),
            "certificate verification needs a session window"
        );
        // When dumping, the built config is only used to observe the effective, secret-stripped
        // PropertySet; we never start a session. Secrets are stripped on `build()` anyway, so there
        // is no point prompting for them: fill a placeholder instead.
        let dump = self.dump_rdp.is_some();
        let builder = match self.keyboard_layout {
            Some(layout) => self.builder.with_keyboard_layout(layout),
            None => self.builder,
        };
        prompt_missing(builder, dump)
    }

    /// Path to the log file requested on the CLI, if any.
    pub fn log_file(&self) -> Option<&str> {
        self.log_file.as_deref()
    }

    /// Path to dump the effective `.rdp` PropertySet to, if `--dump-rdp` was given.
    pub fn dump_rdp(&self) -> Option<&std::path::Path> {
        self.dump_rdp.as_deref()
    }

    /// Whether the viewer should host the local RPC server.
    pub fn rpc_mode(&self) -> bool {
        self.rpc
    }

    /// Endpoint explicitly selected for the RPC host.
    pub fn rpc_endpoint(&self) -> Option<&str> {
        self.rpc_endpoint.as_deref()
    }
}

/// Apply CLI overrides on top of a builder that already reflects the `.rdp` file. Every flag that is
/// present overwrites the corresponding builder (and mirrored property) value.
fn apply_cli_to_builder(
    mut builder: ConfigBuilder,
    args: Args,
    redirect_clipboard: bool,
    redirect_webauthn: bool,
) -> ConfigBuilder {
    // Validate the codecs early to surface help text before connecting.
    {
        let codecs: Vec<_> = args.codecs.iter().map(String::as_str).collect();
        if let Err(help) = client_codecs_capabilities(&codecs) {
            print!("{help}");
            std::process::exit(0);
        }
    }

    if let Some(destination) = args.destination {
        builder = builder.with_destination(destination);
    }
    if let Some(username) = args.username {
        builder = builder.with_username(username);
    }
    if let Some(password) = args.password {
        builder = builder.with_password(password);
    }
    if let Some(domain) = args.domain {
        builder = builder.with_domain(domain);
    }
    if let Some(scale) = args.scale_desktop {
        builder = builder.with_desktop_scale_factor(scale);
    }
    if let Some(width) = args.desktop_width {
        builder = builder.with_desktop_width(width);
    }
    if let Some(height) = args.desktop_height {
        builder = builder.with_desktop_height(height);
    }
    if let Some(color_depth) = args.color_depth {
        builder = builder.with_color_depth(color_depth);
    }
    if args.no_credssp {
        builder = builder.with_credssp(false);
    }
    if args.no_tls {
        builder = builder.with_tls(false);
    }
    if args.no_server_pointer {
        builder = builder.with_server_pointer(false);
    }
    if args.autologon {
        builder = builder.with_autologon(true);
    }
    if args.no_compression {
        builder = builder.with_compression(false);
    }
    if let Some(level) = args.compression_level {
        builder = builder.with_compression_level(level);
    }
    if let Some(minutes) = args.prevent_session_lock {
        builder = builder.with_fake_events_interval(Duration::from_secs(u64::from(minutes) * 60));
    }

    // Transport overrides: RDCleanPath takes precedence over Gateway.
    if let Some(vm_id) = args.vmconnect {
        let mode = if args.vmconnect_basic {
            VmConnectMode::Basic
        } else {
            VmConnectMode::Enhanced
        };
        builder = builder.with_vmconnect_mode(vm_id, mode);
    }
    #[cfg(windows)]
    if args.vmconnect_current_user {
        builder = builder.with_vmconnect_current_user(true);
    }

    if let Some(url) = args.rdcleanpath_url {
        builder = builder.with_transport(TransportKind::RDCleanPath { url });

        if let Some(token) = args.rdcleanpath_token {
            builder = builder.with_rdcleanpath_token(token);
        }
    } else if let Some(endpoint) = args.gw_endpoint {
        builder = builder.with_transport(TransportKind::Gateway {
            endpoint,
            prefer_direct: false,
        });

        if let Some(username) = args.gw_user {
            builder = builder.with_gateway_username(username);
        }
        if let Some(password) = args.gw_pass {
            builder = builder.with_gateway_password(password);
        }
    }

    builder = builder.with_clipboard(resolve_clipboard_type(args.clipboard_type, redirect_clipboard));

    // Viewer enables ironrdp-client `webauthn` through `client-all`.
    let webauthn = if args.webauthn {
        true
    } else if args.no_webauthn {
        false
    } else {
        redirect_webauthn
    };
    builder = builder.with_webauthn(webauthn);

    // Sharing the list of local devices requires an explicit choice, even for an imported file.
    builder = builder
        .with_audio_endpoint_redirection(args.multiple_audio_devices)
        .with_sync_server_default_audio_device(false);
    if args.audio_disable {
        builder = builder.with_sound(false);
    }

    if let Some(device) = args.audio_output_device {
        builder = builder.with_audio_output_device(Some(device));
    }
    if let Some(device) = args.audio_input_device {
        builder = builder.with_audio_input_device(Some(device));
    }
    if let Some(ms) = args.audio_latency_ms {
        builder = builder.with_audio_latency(Duration::from_millis(ms));
    }
    if args.microphone || args.multiple_audio_devices {
        // A file granting access to one input cannot grant access to every local microphone.
        builder = builder.with_audio_capture(args.microphone);
    }

    // CLI-only knobs that are not representable as `.rdp` properties.
    // TODO/FIXME: Some of these, we may want to add support for storing in .rdp files (e.g.: IME file name can be reasonably seen as a connection option)
    builder = builder
        .with_keyboard_type(args.keyboard_type.into_pdu())
        .with_keyboard_subtype(args.keyboard_subtype)
        .with_keyboard_functional_keys_count(args.keyboard_functional_keys_count)
        .with_ime_file_name(args.ime_file_name)
        .with_dig_product_id(args.dig_product_id)
        .with_codecs(args.codecs);

    for proxy in args.dvc_proxy {
        builder = builder.with_dvc_pipe_proxy(proxy);
    }

    #[cfg(windows)]
    for plugin in args.dvc_plugin {
        builder = builder.with_dvc_plugin(plugin);
    }

    builder
}

/// Resolve the remaining [`MissingField`]s by prompting for credentials/addresses and deriving the
/// frontend-specific client identity, then build the [`Config`].
///
/// When `dump` is set, the resulting config is only used to observe the effective, secret-stripped
/// PropertySet (no session is started). Secret fields are stripped on `build()` regardless, so they
/// are filled with a placeholder instead of being prompted for.
fn prompt_missing(mut builder: ConfigBuilder, dump: bool) -> anyhow::Result<Config> {
    // Stripped on `build()`, so any value works when only dumping the PropertySet.
    const DUMP_SECRET_PLACEHOLDER: &str = "<stripped>";

    for field in builder.missing() {
        builder = match field {
            MissingField::ServerAddress => {
                let dest = inquire::Text::new("Server address:")
                    .prompt()
                    .context("Address prompt")?
                    .pipe(Destination::new)?;
                builder.with_destination(dest)
            }
            MissingField::Username => {
                let username = inquire::Text::new("Username:").prompt().context("Username prompt")?;
                builder.with_username(username)
            }
            MissingField::Password if dump => builder.with_password(DUMP_SECRET_PLACEHOLDER),
            MissingField::Password => {
                let password = inquire::Password::new("Password:")
                    .without_confirmation()
                    .prompt()
                    .context("Password prompt")?;
                builder.with_password(password)
            }
            MissingField::GatewayUsername => {
                let username = inquire::Text::new("Gateway username:")
                    .prompt()
                    .context("Gateway username prompt")?;
                builder.with_gateway_username(username)
            }
            MissingField::GatewayPassword if dump => builder.with_gateway_password(DUMP_SECRET_PLACEHOLDER),
            MissingField::GatewayPassword => {
                let password = inquire::Password::new("Gateway password:")
                    .without_confirmation()
                    .prompt()
                    .context("Gateway password prompt")?;
                builder.with_gateway_password(password)
            }
            MissingField::RDCleanPathToken if dump => builder.with_rdcleanpath_token(DUMP_SECRET_PLACEHOLDER),
            MissingField::RDCleanPathToken => {
                let token = inquire::Text::new("RDCleanPath token:")
                    .prompt()
                    .context("RDCleanPath token prompt")?;
                builder.with_rdcleanpath_token(token)
            }
            // Frontend-derived identity: never prompted.
            MissingField::ClientBuild => builder.with_client_build(client_build()),
            MissingField::ClientDir => {
                // NOTE: hardcode this value like in freerdp
                // https://github.com/FreeRDP/FreeRDP/blob/4e24b966c86fdf494a782f0dfcfc43a057a2ea60/libfreerdp/core/settings.c#LL49C34-L49C70
                builder.with_client_dir("C:\\Windows\\System32\\mstscax.dll")
            }
            MissingField::Platform => builder.with_platform(current_platform()),
            MissingField::ClientName => builder.with_client_name(client_name()),
        };
    }

    builder.build()
}

fn client_build() -> u32 {
    semver::Version::parse(env!("CARGO_PKG_VERSION"))
        .map_or(0, |v| v.major * 100 + v.minor * 10 + v.patch)
        .try_into()
        .unwrap_or(0)
}

fn client_name() -> String {
    whoami::hostname().unwrap_or_else(|_| "ironrdp".to_owned())
}

fn current_platform() -> MajorPlatformType {
    match whoami::platform() {
        whoami::Platform::Windows => MajorPlatformType::WINDOWS,
        whoami::Platform::Linux => MajorPlatformType::UNIX,
        whoami::Platform::Mac => MajorPlatformType::MACINTOSH,
        whoami::Platform::Ios => MajorPlatformType::IOS,
        whoami::Platform::Android => MajorPlatformType::ANDROID,
        _ => MajorPlatformType::UNSPECIFIED,
    }
}

pub fn parse_config() -> anyhow::Result<Config> {
    ViewerConfig::parse_args()?.into_config()
}

pub fn parse_config_from<I, T>(args: I) -> anyhow::Result<Config>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    ViewerConfig::parse_from(args)?.into_config()
}

fn resolve_clipboard_type(cli: ClipboardType, redirect_clipboard: bool) -> ResolvedClipboardType {
    if !redirect_clipboard {
        return ResolvedClipboardType::Disable;
    }

    match cli {
        ClipboardType::Enable => ResolvedClipboardType::Enable,
        ClipboardType::Disable => ResolvedClipboardType::Disable,
        ClipboardType::Stub => ResolvedClipboardType::Stub,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_ipv6_address_keeps_the_same_host_with_or_without_a_port() {
        for (input, port) in [
            ("[2001:db8::1]", 3389),
            ("2001:db8::1", 3389),
            ("[2001:db8::1]:3390", 3390),
        ] {
            let dest = parse_destination(input).expect("IPv6 address");
            assert_eq!(dest.name(), "2001:db8::1");
            assert_eq!(dest.port(), port);
        }
    }

    #[test]
    fn the_launcher_prefix_delimits_only_the_password_and_a_short_write_is_rejected() {
        let mut input = &b"\0\x05 \xc5\xbe\n x"[..];
        assert_eq!(
            super::read_launcher_password(&mut input).expect("complete frame"),
            " ž\n "
        );
        assert_eq!(input, b"x");
        for invalid in [b"\0".as_slice(), b"\0\0", b"\0\x03ab", b"\x10\x01", b"\0\x02z\0"] {
            assert!(super::read_launcher_password(invalid).is_err());
        }
    }

    #[test]
    fn pipe_password_preserves_whitespace_and_rejects_oversized_or_invalid_input() {
        assert_eq!(
            super::read_password(&b"  sample\n "[..]).expect("valid UTF-8 password"),
            "  sample\n "
        );
        assert!(super::read_password(&b""[..]).is_err());
        assert!(super::read_password(&b"x\0y"[..]).is_err());
        assert!(super::read_password(&[0xff][..]).is_err());
        assert!(super::read_password(&[1; 4096][..]).is_ok());
        assert!(super::read_password(&[1; 4097][..]).is_err());
    }

    use super::*;

    #[test]
    fn a_selected_layout_reaches_the_connector() {
        for (layout, id) in [("0000041A", 0x041a), ("0x10409", 0x0001_0409), ("0", 0)] {
            let config = parse_config_from([
                "winrdp-session",
                "desktop.example",
                "--username",
                "example",
                "--password",
                "test-only",
                "--keyboard-layout",
                layout,
            ])
            .expect("valid layout identifier");
            assert_eq!(config.connector().keyboard_layout, id);
        }
    }

    #[test]
    fn the_standalone_viewer_uses_the_same_low_delay_buffer_as_the_launcher() {
        let config = parse_config_from([
            "winrdp-session",
            "desktop.example",
            "--username",
            "example",
            "--password",
            "test-only",
        ])
        .expect("default audio settings");
        assert_eq!(config.channels().audio.latency, Some(Duration::from_millis(50)));
        assert!(!config.channels().audio_endpoints.enabled);
        assert_eq!(config.audio_quality_mode(), AudioQualityMode::High);
        assert_eq!(config.tcp_connect_attempt_timeout(), Some(Duration::from_secs(8)));
    }

    #[test]
    fn a_selected_device_does_not_enable_microphone_redirection() {
        let config = parse_config_from([
            "winrdp-session",
            "desktop.example",
            "--username",
            "example",
            "--password",
            "test-only",
            "--audio-input-device",
            "alsa:USB",
            "--audio-output-device",
            "alsa:Headphones",
            "--audio-latency-ms",
            "50",
        ])
        .expect("valid session arguments");
        let channels = config.channels();
        assert!(!channels.audio_capture);
        assert_eq!(channels.audio.input_device.as_deref(), Some("alsa:USB"));
        assert_eq!(channels.audio.output_device.as_deref(), Some("alsa:Headphones"));
        assert_eq!(channels.audio.latency, Some(Duration::from_millis(50)));
    }

    #[test]
    fn a_connection_file_cannot_expand_a_single_microphone_to_every_input() {
        let file = tempfile::NamedTempFile::new().expect("temporary connection file");
        std::fs::write(
            file.path(),
            concat!(
                "full address:s:desktop.example\r\n",
                "audiocapturemode:i:1\r\n",
                "ironrdp_redirectmultipleaudiodevices:i:1\r\n",
                "ironrdp_syncserverdefaultaudiodevice:i:1\r\n",
            ),
        )
        .expect("write audio permissions");
        let mut args = vec![
            "winrdp-session",
            "--rdp-file",
            file.path().to_str().expect("test file path"),
            "--username",
            "example",
            "--password",
            "test-only",
        ];
        let single = parse_config_from(&args).expect("selected input");
        assert!(single.channels().audio_capture);
        assert!(!single.channels().audio_endpoints.enabled);
        assert!(!single.channels().audio_endpoints.sync_server_default_device);
        args.push("--multiple-audio-devices");
        let outputs = parse_config_from(&args).expect("multiple speakers");
        assert!(outputs.channels().audio_endpoints.enabled);
        assert!(!outputs.channels().audio_capture);
        assert!(!outputs.channels().audio_endpoints.sync_server_default_device);
        args.push("--microphone");
        let all = parse_config_from(args).expect("multiple inputs");
        assert!(all.channels().audio_endpoints.enabled && all.channels().audio_capture);
    }

    #[test]
    fn listing_speakers_never_grants_microphone_access() {
        let config = parse_config_from([
            "winrdp-session",
            "desktop.example",
            "--username",
            "example",
            "--password",
            "test-only",
            "--multiple-audio-devices",
        ])
        .expect("multiple playback devices");
        let channels = config.channels();
        assert!(channels.audio_endpoints.enabled && channels.sound);
        assert!(!channels.audio_endpoints.sync_server_default_device);
        assert!(!channels.audio_capture);
    }

    #[test]
    fn microphone_redirection_is_independent_of_speaker_playback() {
        let config = parse_config_from([
            "winrdp-session",
            "desktop.example",
            "--username",
            "example",
            "--password",
            "test-only",
            "--audio-disable",
            "--microphone",
            "--multiple-audio-devices",
            "--audio-input-device",
            "USB headset",
        ])
        .expect("capture with muted playback");
        let channels = config.channels();
        assert!(channels.audio_capture && channels.audio_endpoints.enabled);
        assert!(!channels.sound);
        assert_eq!(channels.audio.input_device.as_deref(), Some("USB headset"));
    }

    #[test]
    fn reject_playback_delays_outside_the_supported_range() {
        for delay in ["0", "19", "2001"] {
            assert!(Args::try_parse_from(["winrdp-session", "--audio-latency-ms", delay]).is_err());
        }
    }
}
