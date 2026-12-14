use std::{os::windows::ffi::OsStrExt, path::PathBuf};

use windows::{
    Win32::{
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, IDropSource, OleInitialize},
        },
        UI::Shell::{BHID_DataObject, Common::ITEMIDLIST, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop, SHParseDisplayName},
    },
    core::PCWSTR,
};

use super::Outcome;

/// Arrastra `paths` (todos de la misma carpeta) con el arrastre del Explorador, que pone la
/// imagen y deja copiar, mover o enlazar. Bloquea el hilo hasta soltar o cancelar.
pub fn start(paths: &[PathBuf]) -> Result<Outcome, String> {
    if paths.is_empty() {
        return Err("nothing_selected".to_owned());
    }
    unsafe {
        let _ = OleInitialize(None);
    }
    let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(paths.len());
    let result = (|| {
        for path in paths {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None) }.map_err(|e| format!("io:{e}"))?;
            pidls.push(pidl);
        }
        let list: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| p.cast_const()).collect();
        let items = unsafe { SHCreateShellItemArrayFromIDLists(&list) }.map_err(|e| format!("io:{e}"))?;
        let data: IDataObject = unsafe { items.BindToHandler(None, &BHID_DataObject) }.map_err(|e| format!("io:{e}"))?;
        let effect = unsafe { SHDoDragDrop(None, &data, None::<&IDropSource>, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK) }
            .map_err(|e| format!("io:{e}"))?;
        Ok(outcome_of(effect))
    })();
    for pidl in pidls {
        unsafe { ILFree(Some(pidl.cast_const())) };
    }
    result
}

fn outcome_of(effect: DROPEFFECT) -> Outcome {
    if effect.0 & DROPEFFECT_MOVE.0 != 0 {
        Outcome::Move
    } else if effect.0 & DROPEFFECT_LINK.0 != 0 {
        Outcome::Link
    } else if effect.0 & DROPEFFECT_COPY.0 != 0 {
        Outcome::Copy
    } else {
        Outcome::None
    }
}
