//! Tells when an X11 window is minimized, or on another workspace if the window manager says so.
//! Winit only reports windows the X server knows to be covered, and with a compositor it knows
//! of none.

use winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
use winit::window::Window;
use x11rb::connection::Connection as _;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, MapState, Window as WindowId,
};
use x11rb::rust_connection::RustConnection;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_STATE,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
    }
}

/// Calls `report` from another thread whenever the window is minimized or shown again, until it
/// returns `false` or the window is gone. Does nothing on Wayland.
pub(crate) fn watch(window: &Window, report: impl Fn(bool) -> bool + Send + 'static) {
    let id = match window.window_handle().map(|handle| handle.as_raw()) {
        Ok(RawWindowHandle::Xlib(handle)) => WindowId::try_from(handle.window).ok(),
        Ok(RawWindowHandle::Xcb(handle)) => Some(handle.window.get()),
        _ => None,
    };
    let Some(id) = id else {
        return;
    };
    // The thread sleeps in the X connection and ends with the process at the latest.
    let watching = std::thread::Builder::new().name("x11-minimized".into()).spawn(move || {
        if let Err(error) = watch_window(id, report) {
            tracing::debug!(%error, "Stopped watching whether the window is minimized");
        }
    });
    if let Err(error) = watching {
        tracing::warn!(%error, "Unable to watch whether the window is minimized");
    }
}

fn watch_window(window: WindowId, report: impl Fn(bool) -> bool) -> Result<(), ReplyOrIdError> {
    let (connection, _) = x11rb::connect(None).map_err(|_| x11rb::errors::ConnectionError::UnknownError)?;
    let atoms = Atoms::new(&connection)?.reply()?;
    let events = EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY;
    // Every client has an event mask of its own, so this leaves winit's alone.
    connection
        .change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(events))?
        .check()?;
    let mut minimized = false;
    loop {
        let now = is_minimized(&connection, &atoms, window)?;
        if now != minimized {
            minimized = now;
            if !report(minimized) {
                return Ok(());
            }
        }
        loop {
            match connection.wait_for_event()? {
                Event::PropertyNotify(event) if [atoms.WM_STATE, atoms._NET_WM_STATE].contains(&event.atom) => break,
                Event::MapNotify(_) | Event::UnmapNotify(_) => break,
                Event::DestroyNotify(_) => return Ok(()),
                _ => {}
            }
        }
    }
}

fn is_minimized(connection: &RustConnection, atoms: &Atoms, window: WindowId) -> Result<bool, ReplyOrIdError> {
    const WITHDRAWN: u32 = 0;
    const ICONIC: u32 = 3;
    let states = connection.get_property(false, window, atoms._NET_WM_STATE, AtomEnum::ATOM, 0, 64)?;
    let state = connection.get_property(false, window, atoms.WM_STATE, atoms.WM_STATE, 0, 1)?;
    let attributes = connection.get_window_attributes(window)?;
    let hidden = states
        .reply()?
        .value32()
        .is_some_and(|mut states| states.any(|state| state == atoms._NET_WM_STATE_HIDDEN));
    let state = state.reply()?.value32().and_then(|mut state| state.next());
    let viewable = attributes.reply()?.map_state == MapState::VIEWABLE;
    // i3 withdraws the windows of another workspace. A window manager that exits can leave the
    // same state on a visible window.
    Ok(hidden || state == Some(ICONIC) || (state == Some(WITHDRAWN) && !viewable))
}
