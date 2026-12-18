use gtk4::gdk;
use gtk4::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendCapabilities {
    pub is_wayland: bool,
    pub is_x11: bool,
    pub supports_window_position: bool,
    pub supports_always_on_top: bool,
}

impl BackendCapabilities {
    pub fn detect() -> Self {
        let backend_name = gdk::Display::default()
            .map(|d| d.type_().name().to_string())
            .unwrap_or_default();

        let is_wayland = backend_name.contains("Wayland");
        let is_x11 = backend_name.contains("X11");
        let x11_compiled = cfg!(feature = "x11");

        Self {
            is_wayland,
            is_x11,
            supports_window_position: is_x11 && x11_compiled,
            supports_always_on_top: is_x11 && x11_compiled,
        }
    }
}

#[cfg(feature = "x11")]
mod x11_cache {
    use std::cell::RefCell;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    use x11rb::rust_connection::RustConnection;

    pub struct CachedX11 {
        pub conn: RustConnection,
        pub root: u32,
        pub atom_wm_state: u32,
        pub atom_wm_state_above: u32,
    }

    thread_local! {
        static X11_CLIENT: RefCell<Option<CachedX11>> = const { RefCell::new(None) };
    }

    pub fn with_x11<R>(f: impl FnOnce(&CachedX11) -> Option<R>) -> Option<R> {
        X11_CLIENT.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                let (conn, screen_num) = RustConnection::connect(None).ok()?;
                let root = conn.setup().roots.get(screen_num)?.root;
                let atom_wm_state = conn
                    .intern_atom(false, b"_NET_WM_STATE")
                    .ok()?
                    .reply()
                    .ok()?
                    .atom;
                let atom_wm_state_above = conn
                    .intern_atom(false, b"_NET_WM_STATE_ABOVE")
                    .ok()?
                    .reply()
                    .ok()?
                    .atom;
                *slot = Some(CachedX11 {
                    conn,
                    root,
                    atom_wm_state,
                    atom_wm_state_above,
                });
            }
            slot.as_ref().and_then(f)
        })
    }
}

/// Applies saved (x, y) window coordinates on X11 when `--features x11` is enabled.
/// On Wayland, `xdg-shell` forbids client-controlled global window positioning, so this is a no-op.
#[cfg(feature = "x11")]
pub fn apply_window_position(window: &gtk4::ApplicationWindow, x: i32, y: i32) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt};

    let Some(surface) = window.surface() else {
        return;
    };
    let Some(x11_surface) = surface.downcast_ref::<gdk4_x11::X11Surface>() else {
        return;
    };
    let xid = x11_surface.xid() as u32;

    x11_cache::with_x11(|x11| {
        let aux = ConfigureWindowAux::new().x(x).y(y);
        let _ = x11.conn.configure_window(xid, &aux);
        let _ = x11.conn.flush();
        Some(())
    });
}

#[cfg(not(feature = "x11"))]
pub fn apply_window_position(_window: &gtk4::ApplicationWindow, _x: i32, _y: i32) {}

/// Queries current screen-relative (x, y) coordinates on X11 when `--features x11` is enabled.
/// Returns `None` on Wayland because compositors do not expose global window coordinates.
#[cfg(feature = "x11")]
pub fn read_window_position(window: &gtk4::ApplicationWindow) -> Option<(i32, i32)> {
    use x11rb::protocol::xproto::ConnectionExt;

    let surface = window.surface()?;
    let x11_surface = surface.downcast_ref::<gdk4_x11::X11Surface>()?;
    let xid = x11_surface.xid() as u32;

    x11_cache::with_x11(|x11| {
        let reply = x11
            .conn
            .translate_coordinates(xid, x11.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some((i32::from(reply.dst_x), i32::from(reply.dst_y)))
    })
}

#[cfg(not(feature = "x11"))]
pub fn read_window_position(_window: &gtk4::ApplicationWindow) -> Option<(i32, i32)> {
    None
}

/// Toggles `_NET_WM_STATE_ABOVE` on X11 when `--features x11` is enabled.
/// Returns `true` if applied, `false` on Wayland or unsupported sessions.
#[cfg(feature = "x11")]
pub fn set_always_on_top(window: &gtk4::ApplicationWindow, enabled: bool) -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        ClientMessageData, ClientMessageEvent, ConnectionExt, EventMask, CLIENT_MESSAGE_EVENT,
    };

    let Some(surface) = window.surface() else {
        return false;
    };
    let Some(x11_surface) = surface.downcast_ref::<gdk4_x11::X11Surface>() else {
        return false;
    };
    let xid = x11_surface.xid() as u32;

    x11_cache::with_x11(|x11| {
        let action = if enabled { 1u32 } else { 0u32 };
        let event = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: xid,
            type_: x11.atom_wm_state,
            data: ClientMessageData::from([action, x11.atom_wm_state_above, 0, 1, 0]),
        };

        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let sent = x11.conn.send_event(false, x11.root, mask, event).is_ok();
        let _ = x11.conn.flush();
        Some(sent)
    })
    .unwrap_or(false)
}

#[cfg(not(feature = "x11"))]
pub fn set_always_on_top(_window: &gtk4::ApplicationWindow, _enabled: bool) -> bool {
    false
}
