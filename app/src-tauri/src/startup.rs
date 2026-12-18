use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_autostart::ManagerExt;

use crate::settings::Interface;

/// Argumento con el que el sistema arranca DuxCommander al iniciar sesión.
pub const AUTOSTART_ARG: &str = "--autostart";
const TRAY_ID: &str = "main";
const MAIN: &str = "main";

/// Cómo se muestra la ventana al arrancar: a mano manda `start_maximized`; al iniciar con el sistema, `autostart_mode`.
pub fn start_mode(ui: &Interface, from_autostart: bool) -> &str {
    if from_autostart {
        ui.autostart_mode.as_str()
    } else if ui.start_maximized {
        "maximized"
    } else {
        "normal"
    }
}

/// Muestra la ventana principal según el modo de arranque y crea el icono de la bandeja si hace falta.
pub fn apply(app: &AppHandle, ui: &Interface, from_autostart: bool) {
    let mut mode = start_mode(ui, from_autostart);
    if (mode == "tray" || ui.close_to_tray) && !ensure_tray(app) && mode == "tray" {
        mode = "minimized";
    }
    let Some(window) = app.get_webview_window(MAIN) else { return };
    match mode {
        "tray" => {}
        "minimized" => {
            let _ = window.show();
            let _ = window.minimize();
        }
        "maximized" => {
            let _ = window.maximize();
            let _ = window.show();
        }
        _ => {
            let _ = window.show();
        }
    }
}

/// Aplica los ajustes guardados: inicio con el sistema y bandeja.
pub fn configure(app: &AppHandle, ui: &Interface) -> Result<(), String> {
    if ui.close_to_tray {
        ensure_tray(app);
    }
    let manager = app.autolaunch();
    let enabled = manager.is_enabled().unwrap_or(false);
    if ui.autostart != enabled {
        let result = if ui.autostart { manager.enable() } else { manager.disable() };
        result.map_err(|_| "autostart_failed".to_owned())?;
    }
    Ok(())
}

/// Saca la ventana principal de la bandeja o de minimizada y le da el foco.
pub fn reveal(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        reveal_window(&window);
    }
}

fn reveal_window(window: &WebviewWindow) {
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// Crea el icono de la bandeja si no existe; `false` si el sistema no lo admite.
fn ensure_tray(app: &AppHandle) -> bool {
    if app.tray_by_id(TRAY_ID).is_some() {
        return true;
    }
    let es = crate::settings_path(app).map(|p| crate::settings::load(&p).interface.language != "en").unwrap_or(true);
    let (show_text, quit_text) = if es { ("Mostrar DuxCommander", "Salir") } else { ("Show DuxCommander", "Quit") };
    let Ok(show) = MenuItem::with_id(app, "show", show_text, true, None::<&str>) else { return false };
    let Ok(quit) = MenuItem::with_id(app, "quit", quit_text, true, None::<&str>) else { return false };
    let Ok(menu) = Menu::with_items(app, &[&show, &quit]) else { return false };
    let mut builder = TrayIconBuilder::with_id(TRAY_ID).tooltip("DuxCommander").menu(&menu).show_menu_on_left_click(false);
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => reveal(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click { button: tauri::tray::MouseButton::Left, .. } = event {
                reveal(tray.app_handle());
            }
        })
        .build(app)
        .is_ok()
}

/// La ventana principal se cierra a la bandeja cuando `close_to_tray` está activo y el icono existe.
pub fn close_to_tray(app: &AppHandle) -> bool {
    let wants = crate::settings_path(app).map(|p| crate::settings::load(&p).interface.close_to_tray).unwrap_or(false);
    wants && app.tray_by_id(TRAY_ID).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mano_abre_maximizada_o_normal_y_con_el_sistema_segun_su_modo() {
        let mut ui = Interface::default();
        assert_eq!(start_mode(&ui, false), "maximized");
        ui.start_maximized = false;
        assert_eq!(start_mode(&ui, false), "normal");
        assert_eq!(start_mode(&ui, true), "tray");
        ui.autostart_mode = "minimized".into();
        assert_eq!(start_mode(&ui, true), "minimized");
    }
}
