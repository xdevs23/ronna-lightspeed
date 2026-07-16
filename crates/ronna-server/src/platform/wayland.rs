use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};

const XDG_DECORATION_MANAGER: &str = "zxdg_decoration_manager_v1";

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

/// Returns `true` if the Wayland compositor advertises
/// `zxdg_decoration_manager_v1`, meaning it can provide server-side
/// window decorations and our CSD controls are unnecessary.
///
/// Returns `false` when not on Wayland or if the protocol is absent
/// (e.g. GNOME/Mutter, which only supports CSD).
pub fn compositor_supports_ssd() -> bool {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(_) => return false,
    };

    let (globals, _queue) = match registry_queue_init::<State>(&conn) {
        Ok(result) => result,
        Err(_) => return false,
    };

    globals
        .contents()
        .with_list(|list| list.iter().any(|g| g.interface == XDG_DECORATION_MANAGER))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssd_detection_does_not_panic() {
        // Should return false in test environments (no Wayland display)
        let result = compositor_supports_ssd();
        assert!(!result || std::env::var("WAYLAND_DISPLAY").is_ok());
    }
}
