use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use gtk::{gdk, glib, prelude::*};

use super::Outcome;

/// URI `file://` de cada ruta, con los caracteres especiales codificados (`#`, `%`, espacios, no ASCII).
pub fn file_uris(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().filter_map(|p| glib::filename_to_uri(p, None).ok().map(|u| u.to_string())).collect()
}

/// Empieza a arrastrar `paths` desde `window` con el botón izquierdo pulsado. Devuelve en cuanto
/// empieza; `done` se llama una vez, al soltar o cancelar, con lo que hizo el destino.
pub fn start<F: FnOnce(Outcome) + 'static>(window: &gtk::ApplicationWindow, paths: &[PathBuf], done: F) -> Result<(), String> {
    let uris = file_uris(paths);
    if uris.is_empty() {
        return Err("nothing_selected".to_owned());
    }
    let actions = gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK;
    window.drag_source_set(gdk::ModifierType::BUTTON1_MASK, &[], actions);
    window.drag_source_add_uri_targets();
    let Some(targets) = window.drag_source_get_target_list() else {
        window.drag_source_unset();
        return Err("drag_failed".to_owned());
    };
    let handlers: Rc<RefCell<Vec<glib::SignalHandlerId>>> = Rc::default();
    let failed = Rc::new(Cell::new(false));
    let done = Rc::new(RefCell::new(Some(done)));

    let data_id = window.connect_drag_data_get(move |_, _, data, _, _| {
        let refs: Vec<&str> = uris.iter().map(String::as_str).collect();
        data.set_uris(&refs);
    });
    let failed_flag = failed.clone();
    let failed_id = window.connect_drag_failed(move |_, _, _| {
        failed_flag.set(true);
        glib::Propagation::Proceed
    });
    let end_handlers = handlers.clone();
    let end_id = window.connect_drag_end(move |w, ctx| {
        let outcome = if failed.get() { Outcome::None } else { outcome_of(ctx.selected_action()) };
        release(w, &end_handlers);
        if let Some(f) = done.borrow_mut().take() {
            f(outcome);
        }
    });
    handlers.borrow_mut().extend([data_id, failed_id, end_id]);

    if window.drag_begin_with_coordinates(&targets, actions, 1, None, -1, -1).is_none() {
        release(window, &handlers);
        return Err("drag_failed".to_owned());
    }
    Ok(())
}

fn release(window: &gtk::ApplicationWindow, handlers: &Rc<RefCell<Vec<glib::SignalHandlerId>>>) {
    for id in handlers.borrow_mut().drain(..) {
        window.disconnect(id);
    }
    window.drag_source_unset();
}

fn outcome_of(action: gdk::DragAction) -> Outcome {
    if action.contains(gdk::DragAction::MOVE) {
        Outcome::Move
    } else if action.contains(gdk::DragAction::LINK) {
        Outcome::Link
    } else if action.contains(gdk::DragAction::COPY) {
        Outcome::Copy
    } else {
        Outcome::None
    }
}
