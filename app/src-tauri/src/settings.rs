//! Ajustes del usuario en `settings.toml`. Todo valor leído del disco se normaliza: lo que no
//! es válido vuelve a su valor por defecto, así un fichero editado a mano nunca rompe el arranque.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const PALETTES: &[&str] =
    &["dux", "nord", "catppuccin", "tokyo", "gruvbox", "rosepine", "solarized", "oled"];

/// Esquemas de color de la terminal; `app` sigue al tema de la aplicación.
pub const TERM_THEMES: &[&str] =
    &["app", "dark", "light", "solarized_dark", "solarized_light", "nord", "gruvbox", "one_dark", "high_contrast"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    pub panels: Panels,
    pub interface: Interface,
    pub behavior: Behavior,
    pub queue: QueueSettings,
    pub terminal: TerminalSettings,
    pub connections: Connections,
    pub keys: BTreeMap<String, String>,
    pub favorites: Vec<Favorite>,
    /// Sincronizaciones guardadas: las dos carpetas y las opciones de comparar.
    pub syncs: Vec<SavedSync>,
    /// Juegos de columnas definidos por el usuario.
    pub column_sets: Vec<ColumnSet>,
    /// Modos de vista: el juego de columnas que se aplica solo al entrar en una ruta que casa.
    pub view_modes: Vec<ViewMode>,
    /// Botones de usuario, después de los fijos de la barra de herramientas.
    pub buttons: Vec<UserItem>,
    /// Menú «Usuario» de la barra de menús.
    pub user_menu: Vec<UserItem>,
    /// Configuraciones guardadas del renombrado múltiple.
    pub rename_presets: Vec<RenamePreset>,
    /// Búsquedas guardadas del diálogo de búsqueda.
    pub searches: Vec<SavedSearch>,
    pub search: SearchSettings,
    /// Ficheros fijados en la barra lateral, por ruta.
    pub pinned_files: Vec<String>,
    pub session: Session,
}

/// Índice de nombres para que la búsqueda por nombre sea instantánea.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SearchSettings {
    pub index_enabled: bool,
    /// Carpetas indexadas; vacía = la carpeta personal.
    pub index_roots: Vec<String>,
    /// Nombres de carpeta en los que el índice no entra.
    pub index_excluded: Vec<String>,
    /// Horas tras las que cada índice se vuelve a construir entero.
    pub index_refresh_hours: u32,
}

impl Default for SearchSettings {
    fn default() -> Self {
        Self {
            index_enabled: false,
            index_roots: Vec::new(),
            index_excluded: dux_search::DEFAULT_EXCLUDED.iter().map(|s| (*s).to_owned()).collect(),
            index_refresh_hours: 6,
        }
    }
}

/// Configuración con nombre del renombrado múltiple (todo menos los nombres editados a mano).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RenamePreset {
    pub name: String,
    pub name_template: String,
    pub ext_template: String,
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub only_first: bool,
    pub include_ext: bool,
    pub counter_start: i64,
    pub counter_step: i64,
    pub counter_digits: u32,
    pub case: String,
}

impl Default for RenamePreset {
    fn default() -> Self {
        Self {
            name: String::new(),
            name_template: "[N]".into(),
            ext_template: "[E]".into(),
            search: String::new(),
            replace: String::new(),
            regex: false,
            case_sensitive: false,
            only_first: false,
            include_ext: true,
            counter_start: 1,
            counter_step: 1,
            counter_digits: 1,
            case: "unchanged".into(),
        }
    }
}

/// Botón o entrada del menú de usuario: un comando `dux.*` o un programa externo con sus
/// parámetros (marcadores de `usercmd`). Sin comando ni programa y con título `-` es un separador.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UserItem {
    pub title: String,
    pub command: String,
    pub program: String,
    pub args: String,
    pub dir: String,
    pub icon: String,
}

impl UserItem {
    pub fn is_separator(&self) -> bool {
        self.title == "-" && self.command.is_empty() && self.program.is_empty()
    }
}

fn clean_text(text: &mut String, max: usize) {
    let t = text.trim();
    *text = if t.len() > max || t.chars().any(char::is_control) { String::new() } else { t.to_owned() };
}

fn is_command_id(id: &str) -> bool {
    id.len() <= 64 && id.starts_with("dux.") && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

fn normalize_user_items(items: &mut Vec<UserItem>) {
    items.truncate(100);
    items.retain_mut(|i| {
        i.title = i.title.trim().chars().filter(|c| !c.is_control()).take(120).collect();
        if !is_command_id(&i.command) {
            i.command.clear();
        }
        clean_text(&mut i.program, 4096);
        clean_text(&mut i.args, 4096);
        clean_text(&mut i.dir, 4096);
        if !i.command.is_empty() {
            i.program.clear();
            i.args.clear();
            i.dir.clear();
        }
        if i.icon.len() > 32 || !i.icon.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
            i.icon.clear();
        }
        i.is_separator() || !i.command.is_empty() || !i.program.is_empty()
    });
}

/// Columnas que se pueden poner en un juego, además del nombre, que siempre va primero.
pub const COLUMN_FIELDS: &[&str] = &["ext", "size", "date", "attr", "comment"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct ColumnSet {
    pub name: String,
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct ViewMode {
    /// Máscara de ruta con `*`, `?` y `**`, sin distinguir mayúsculas.
    pub mask: String,
    /// Nombre del juego de columnas.
    pub set: String,
}

/// Búsqueda guardada: los campos y opciones del diálogo de búsqueda.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SavedSearch {
    pub name: String,
    /// Carpeta donde buscar; vacía = la del panel activo al cargarla.
    pub root: String,
    pub mask: String,
    pub mask_regex: bool,
    pub text: String,
    pub text_regex: bool,
    pub text_case: bool,
    pub whole_word: bool,
    pub invert: bool,
    pub depth: Option<u32>,
    pub hidden: bool,
    pub kind: String,
    pub dupes: bool,
    /// Tamaños en `size_unit` (`KB`, `MB`, `GB` o `TB`); admiten decimales.
    pub min_size: Option<f64>,
    pub max_size: Option<f64>,
    pub size_unit: String,
    /// `any`, `newer` (últimos `newer_amount` `newer_unit`) o `between` (`date_from`..`date_to`, `AAAA-MM-DD`).
    pub date_mode: String,
    pub newer_amount: Option<u64>,
    pub newer_unit: String,
    pub date_from: String,
    pub date_to: String,
    /// `any`, `yes` o `no`.
    pub readonly: String,
    pub only_hidden: bool,
    /// Buscar también dentro de los comprimidos (por nombre, no por contenido).
    pub archives: bool,
}

impl Default for SavedSearch {
    fn default() -> Self {
        Self {
            name: String::new(),
            root: String::new(),
            mask: String::new(),
            mask_regex: false,
            text: String::new(),
            text_regex: false,
            text_case: false,
            whole_word: false,
            invert: false,
            depth: None,
            hidden: false,
            kind: "both".into(),
            dupes: false,
            min_size: None,
            max_size: None,
            size_unit: "KB".into(),
            date_mode: "any".into(),
            newer_amount: None,
            newer_unit: "days".into(),
            date_from: String::new(),
            date_to: String::new(),
            readonly: "any".into(),
            only_hidden: false,
            archives: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SavedSync {
    pub name: String,
    pub left: String,
    pub right: String,
    pub recursive: bool,
    pub by_content: bool,
    pub ignore_hidden: bool,
    pub mask: String,
    pub mode: String,
}

impl Default for SavedSync {
    fn default() -> Self {
        Self {
            name: String::new(),
            left: String::new(),
            right: String::new(),
            recursive: true,
            by_content: false,
            ignore_hidden: false,
            mask: String::new(),
            mode: "left_to_right".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Favorite {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Appearance {
    pub mode: String,
    pub palette: String,
    pub accent: String,
    pub font_family: String,
    pub font_size: u8,
    pub icon_size: u8,
    pub row_height: u8,
    pub radius: u8,
    pub colored_icons: bool,
    pub show_icons: bool,
    pub striped_rows: bool,
    pub grid_lines: bool,
    pub bold_dirs: bool,
    pub animations: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Panels {
    pub layout: String,
    pub show_hidden: bool,
    pub dirs_first: bool,
    pub sort: String,
    pub descending: bool,
    /// Vista de una pestaña nueva: `full`, `brief` o `thumbs`.
    pub default_view: String,
    /// Juego de columnas de una pestaña nueva; vacío = el predeterminado.
    pub default_columns: String,
    pub show_ext: bool,
    pub show_size: bool,
    pub show_date: bool,
    pub show_attr: bool,
    /// Columna con el comentario de `descript.ion` en el juego de columnas predeterminado.
    pub show_comment: bool,
    pub size_format: String,
    pub date_format: String,
    pub show_parent_row: bool,
    /// Estado de Git junto a cada nombre, si la carpeta está en un repositorio.
    pub show_git: bool,
    /// Vista de miniaturas disponible (Ctrl+Shift+F1). Desactivada no se genera ninguna miniatura.
    pub thumbnails: bool,
    /// Lado de la miniatura en píxeles.
    pub thumb_size: u32,
    /// Vídeo y otros formatos con los generadores del sistema (`/usr/share/thumbnailers`, `ffmpeg`).
    pub thumb_external: bool,
    /// Leer y guardar en la caché de miniaturas del escritorio (`~/.cache/thumbnails`).
    pub thumb_cache: bool,
    /// No guardar en la caché las miniaturas de carpetas cifradas o de red (SEC-93).
    pub thumb_cache_private: bool,
    /// Imágenes más grandes que esto (MB) no se decodifican dentro de la aplicación.
    pub thumb_max_mb: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Interface {
    pub language: String,
    pub menu_bar: bool,
    pub toolbar: bool,
    pub drive_bar: bool,
    pub tab_bar: bool,
    pub status_line: bool,
    pub command_line: bool,
    pub fn_bar: bool,
    /// La ventana abre maximizada cuando se abre a mano.
    pub start_maximized: bool,
    /// Abrir DuxCommander al iniciar sesión en el sistema.
    pub autostart: bool,
    /// Cómo abre al iniciar con el sistema: `normal`, `maximized`, `minimized` o `tray`.
    pub autostart_mode: String,
    /// Cerrar la ventana la deja en la bandeja del sistema en vez de salir.
    pub close_to_tray: bool,
    /// Barra lateral derecha con visores minimizados y ficheros fijados.
    pub side_bar: bool,
    /// Botones de los comandos más usados al final de la barra (0 los oculta).
    pub toolbar_frequent: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Behavior {
    pub confirm_delete: bool,
    pub confirm_overwrite: bool,
    pub restore_tabs: bool,
    pub quick_search: String,
    /// Dónde busca la búsqueda rápida: `start`, `contains` o `end` del nombre.
    pub quick_match: String,
    /// Resaltar en los nombres lo que casa con la búsqueda rápida.
    pub quick_highlight: bool,
    /// La búsqueda rápida deja en el listado solo lo que casa.
    pub quick_filter: bool,
    pub enter_opens_with_system: bool,
    pub space_moves_down: bool,
    pub delete_to_trash: bool,
    pub default_conflict: String,
    pub right_click: String,
    pub verify_copy: bool,
    pub durable_copy: bool,
    pub speed_limit_kb: u32,
    /// Programa para F4; vacío = el editor predeterminado del sistema.
    pub editor: String,
    /// Trabajos de copia a la vez; 0 = sin límite.
    pub max_jobs: u32,
    /// Los comentarios de `descript.ion` acompañan a los ficheros al copiar, mover, renombrar o borrar.
    pub copy_comments: bool,
}

/// Paralelismo de la cola de copias. En «auto» manda la recomendación según el medio de origen y
/// destino y el equipo; en «manual», los valores de aquí.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct QueueSettings {
    pub mode: String,
    /// Destinos distintos que copian a la vez.
    pub parallel_devices: u32,
    /// Lotes que pueden escribir a la vez en el mismo disco.
    pub same_device: u32,
    /// Hilos para los ficheros pequeños de un lote.
    pub small_workers: u32,
    /// Los lotes de un mismo trabajo pueden ir a la vez si el disco lo admite.
    pub batches_parallel: bool,
}

/// Lo que se aplica a una copia concreta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct QueueLimits {
    pub parallel_devices: u32,
    pub same_device: u32,
    pub small_workers: u32,
}

impl QueueSettings {
    pub fn limits(&self, recommended: dux_extras::media::Recommendation, machine_devices: u32) -> QueueLimits {
        let same_device = |n: u32| if self.batches_parallel { n } else { 1 };
        if self.mode == "manual" {
            QueueLimits { parallel_devices: self.parallel_devices, same_device: same_device(self.same_device), small_workers: self.small_workers }
        } else {
            QueueLimits { parallel_devices: machine_devices, same_device: same_device(recommended.same_device), small_workers: recommended.small_workers }
        }
    }
}

/// Aspecto de las terminales: fuente, tamaño, colores y cursor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TerminalSettings {
    /// Fuente monoespaciada; vacía = la monoespaciada de la aplicación.
    pub font_family: String,
    pub font_size: u8,
    /// Interlineado en porcentaje (100 = normal).
    pub line_height: u8,
    pub theme: String,
    pub cursor_style: String,
    pub cursor_blink: bool,
    pub scrollback: u32,
    /// Copiar al portapapeles lo que se selecciona con el ratón.
    pub copy_on_select: bool,
}

/// Conexiones remotas: reconexión automática y lo que se recuerda de cada pestaña.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Connections {
    /// Ante una caída, reconectar solo y volver a la carpeta en la que se estaba.
    pub auto_reconnect: bool,
    pub reconnect_attempts: u8,
    /// Segundos de espera entre intentos.
    pub reconnect_delay: u8,
    /// Al arrancar, reconectar las pestañas remotas guardadas en la sesión.
    pub restore_remote: bool,
    /// Seguir la carpeta del shell para volver a ella al reconectar o al reabrir la aplicación.
    pub track_term_dir: bool,
    /// Guardar las terminales en la sesión y reabrirlas al arrancar.
    pub restore_terminals: bool,
    /// Clave privada SSH con la que se cifra el respaldo; vacío: `~/.ssh/id_ed25519` o `~/.ssh/id_rsa`.
    pub backup_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Session {
    pub left: Vec<String>,
    pub right: Vec<String>,
    pub left_active: usize,
    pub right_active: usize,
    /// Por cada pestaña de `left`, `""` o `<grupo>:<row|column>` si forma parte de un grupo de vistas divididas.
    pub left_groups: Vec<String>,
    pub right_groups: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            panels: Panels::default(),
            interface: Interface::default(),
            behavior: Behavior::default(),
            queue: QueueSettings::default(),
            terminal: TerminalSettings::default(),
            connections: Connections::default(),
            keys: BTreeMap::new(),
            favorites: Vec::new(),
            syncs: Vec::new(),
            column_sets: Vec::new(),
            view_modes: Vec::new(),
            buttons: Vec::new(),
            user_menu: Vec::new(),
            rename_presets: Vec::new(),
            searches: Vec::new(),
            search: SearchSettings::default(),
            pinned_files: Vec::new(),
            session: Session::default(),
        }
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: "system".into(),
            palette: "dux".into(),
            accent: String::new(),
            font_family: String::new(),
            font_size: 13,
            icon_size: 32,
            row_height: 24,
            radius: 6,
            colored_icons: true,
            show_icons: true,
            striped_rows: false,
            grid_lines: false,
            bold_dirs: false,
            animations: true,
        }
    }
}

impl Default for Panels {
    fn default() -> Self {
        Self {
            layout: "horizontal".into(),
            show_hidden: false,
            dirs_first: true,
            sort: "name".into(),
            descending: false,
            default_view: "full".into(),
            default_columns: String::new(),
            show_ext: true,
            show_size: true,
            show_date: true,
            show_attr: false,
            show_comment: false,
            size_format: "short".into(),
            date_format: "iso".into(),
            show_parent_row: true,
            show_git: true,
            thumbnails: false,
            thumb_size: 128,
            thumb_external: true,
            thumb_cache: true,
            thumb_cache_private: true,
            thumb_max_mb: 50,
        }
    }
}

impl Default for Interface {
    fn default() -> Self {
        Self {
            language: "es".into(),
            menu_bar: true,
            toolbar: true,
            drive_bar: true,
            tab_bar: true,
            status_line: true,
            command_line: true,
            fn_bar: true,
            toolbar_frequent: 5,
            start_maximized: true,
            autostart: false,
            autostart_mode: "tray".into(),
            close_to_tray: false,
            side_bar: true,
        }
    }
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            confirm_delete: true,
            confirm_overwrite: true,
            restore_tabs: true,
            quick_search: "typing".into(),
            quick_match: "start".into(),
            quick_highlight: true,
            quick_filter: true,
            enter_opens_with_system: true,
            space_moves_down: false,
            delete_to_trash: true,
            default_conflict: "ask".into(),
            right_click: "menu".into(),
            verify_copy: false,
            durable_copy: false,
            speed_limit_kb: 0,
            editor: String::new(),
            max_jobs: 2,
            copy_comments: true,
        }
    }
}

impl Default for QueueSettings {
    fn default() -> Self {
        Self { mode: "auto".into(), parallel_devices: 2, same_device: 1, small_workers: 4, batches_parallel: false }
    }
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_family: String::new(),
            font_size: 13,
            line_height: 100,
            theme: "app".into(),
            cursor_style: "block".into(),
            cursor_blink: true,
            scrollback: 5000,
            copy_on_select: false,
        }
    }
}

impl Default for Connections {
    fn default() -> Self {
        Self { auto_reconnect: true, reconnect_attempts: 5, reconnect_delay: 3, restore_remote: true, track_term_dir: true, restore_terminals: true, backup_key: String::new() }
    }
}

fn clean_font(font: &mut String) {
    if font.len() > 120 || font.chars().any(|c| c.is_control() || matches!(c, ';' | '{' | '}' | '<' | '>')) {
        font.clear();
    }
}

fn one_of(value: &mut String, allowed: &[&str], fallback: &str) {
    if !allowed.contains(&value.as_str()) {
        *value = fallback.to_owned();
    }
}

fn is_hex_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

impl Settings {
    pub fn normalized(mut self) -> Self {
        let d = Settings::default();
        let a = &mut self.appearance;
        one_of(&mut a.mode, &["system", "light", "dark"], &d.appearance.mode);
        one_of(&mut a.palette, PALETTES, &d.appearance.palette);
        if !a.accent.is_empty() && !is_hex_color(&a.accent) {
            a.accent.clear();
        }
        clean_font(&mut a.font_family);
        a.font_size = a.font_size.clamp(10, 22);
        a.icon_size = a.icon_size.clamp(12, 32);
        a.row_height = a.row_height.clamp(18, 44);
        a.radius = a.radius.min(14);

        let p = &mut self.panels;
        one_of(&mut p.layout, &["horizontal", "vertical"], &d.panels.layout);
        one_of(&mut p.sort, &["name", "ext", "size", "date"], &d.panels.sort);
        one_of(&mut p.size_format, &["short", "bytes"], &d.panels.size_format);
        one_of(&mut p.date_format, &["iso", "locale", "relative"], &d.panels.date_format);
        p.thumb_size = p.thumb_size.clamp(64, 256);
        p.thumb_max_mb = p.thumb_max_mb.clamp(1, 1024);

        one_of(&mut p.default_view, &["full", "brief", "thumbs"], &d.panels.default_view);
        p.default_columns = p.default_columns.chars().take(64).collect();
        self.pinned_files.retain(|f| !f.trim().is_empty() && f.len() <= 4096);
        self.pinned_files.dedup();
        self.pinned_files.truncate(64);

        one_of(&mut self.interface.language, &["es", "en"], &d.interface.language);
        one_of(&mut self.interface.autostart_mode, &["normal", "maximized", "minimized", "tray"], &d.interface.autostart_mode);
        self.interface.toolbar_frequent = self.interface.toolbar_frequent.min(8);
        one_of(&mut self.behavior.quick_search, &["typing", "ctrl_alt", "off"], &d.behavior.quick_search);
        one_of(&mut self.behavior.quick_match, &["start", "contains", "end"], &d.behavior.quick_match);
        one_of(&mut self.behavior.right_click, &["menu", "select"], &d.behavior.right_click);
        one_of(&mut self.behavior.default_conflict, &["ask", "skip", "overwrite", "overwrite_older", "keep_both"], &d.behavior.default_conflict);

        self.behavior.max_jobs = self.behavior.max_jobs.min(16);
        let q = &mut self.queue;
        one_of(&mut q.mode, &["auto", "manual"], &d.queue.mode);
        q.parallel_devices = q.parallel_devices.clamp(1, 8);
        q.same_device = q.same_device.clamp(1, 8);
        q.small_workers = q.small_workers.clamp(1, 32);

        let term = &mut self.terminal;
        clean_font(&mut term.font_family);
        term.font_size = term.font_size.clamp(8, 32);
        term.line_height = term.line_height.clamp(100, 200);
        one_of(&mut term.theme, TERM_THEMES, &d.terminal.theme);
        one_of(&mut term.cursor_style, &["block", "bar", "underline"], &d.terminal.cursor_style);
        term.scrollback = term.scrollback.clamp(500, 100_000);
        let conn = &mut self.connections;
        conn.reconnect_attempts = conn.reconnect_attempts.clamp(1, 20);
        conn.reconnect_delay = conn.reconnect_delay.clamp(1, 60);
        let key = conn.backup_key.trim().to_owned();
        conn.backup_key = if key.len() > 4096 || key.chars().any(char::is_control) { String::new() } else { key };
        let editor = self.behavior.editor.trim().to_owned();
        self.behavior.editor = if editor.len() > 4096 || editor.chars().any(char::is_control) { String::new() } else { editor };

        self.keys.retain(|id, combo| combo.len() <= 40 && is_command_id(id));
        self.favorites.truncate(200);
        self.favorites.retain(|f| !f.path.is_empty() && f.path.len() <= 4096 && f.name.len() <= 200);
        for f in &mut self.favorites {
            if f.name.trim().is_empty() {
                f.name = f.path.clone();
            }
        }
        self.syncs.truncate(100);
        self.syncs.retain(|x| {
            !x.left.is_empty() && !x.right.is_empty() && x.left.len() <= 4096 && x.right.len() <= 4096 && x.name.len() <= 200 && x.mask.len() <= 1000
        });
        for x in &mut self.syncs {
            one_of(&mut x.mode, &["left_to_right", "right_to_left", "both", "mirror_to_right", "mirror_to_left"], "left_to_right");
            if x.name.trim().is_empty() {
                x.name = format!("{} ⇄ {}", x.left, x.right);
            }
        }
        self.column_sets.truncate(50);
        let mut seen = std::collections::HashSet::new();
        self.column_sets.retain_mut(|c| {
            c.name = c.name.trim().chars().filter(|ch| !ch.is_control()).take(60).collect();
            let mut cols = Vec::new();
            for col in &c.columns {
                if COLUMN_FIELDS.contains(&col.as_str()) && !cols.contains(col) {
                    cols.push(col.clone());
                }
            }
            c.columns = cols;
            !c.name.is_empty() && seen.insert(c.name.to_lowercase())
        });
        self.view_modes.truncate(100);
        let sets: Vec<String> = self.column_sets.iter().map(|c| c.name.clone()).collect();
        self.view_modes.retain(|v| {
            !v.mask.trim().is_empty() && v.mask.len() <= 1000 && !v.mask.chars().any(char::is_control) && sets.contains(&v.set)
        });
        normalize_user_items(&mut self.buttons);
        normalize_user_items(&mut self.user_menu);
        self.rename_presets.truncate(100);
        let mut names = std::collections::HashSet::new();
        self.rename_presets.retain_mut(|r| {
            r.name = r.name.trim().chars().filter(|c| !c.is_control()).take(60).collect();
            for text in [&mut r.name_template, &mut r.ext_template, &mut r.search, &mut r.replace] {
                if text.len() > 1000 || text.chars().any(char::is_control) {
                    text.clear();
                }
            }
            one_of(&mut r.case, &["unchanged", "lower", "upper", "first_of_each_word", "first_letter"], "unchanged");
            r.counter_digits = r.counter_digits.clamp(1, 20);
            !r.name.is_empty() && names.insert(r.name.to_lowercase())
        });
        self.searches.truncate(100);
        let mut names = std::collections::HashSet::new();
        self.searches.retain_mut(|q| {
            q.name = q.name.trim().chars().filter(|c| !c.is_control()).take(60).collect();
            for text in [&mut q.mask, &mut q.text] {
                if text.len() > 1000 || text.chars().any(char::is_control) {
                    text.clear();
                }
            }
            if q.root.len() > 4096 || q.root.chars().any(char::is_control) {
                q.root.clear();
            }
            one_of(&mut q.kind, &["both", "files", "dirs"], "both");
            one_of(&mut q.date_mode, &["any", "newer", "between"], "any");
            one_of(&mut q.newer_unit, &["minutes", "hours", "days", "weeks", "months", "years"], "days");
            one_of(&mut q.readonly, &["any", "yes", "no"], "any");
            one_of(&mut q.size_unit, &["KB", "MB", "GB", "TB"], "KB");
            for size in [&mut q.min_size, &mut q.max_size] {
                *size = size.filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1e12);
            }
            for date in [&mut q.date_from, &mut q.date_to] {
                if !valid_iso_date(date) {
                    date.clear();
                }
            }
            q.depth = q.depth.map(|d| d.min(64));
            !q.name.is_empty() && names.insert(q.name.to_lowercase())
        });
        let x = &mut self.search;
        let mut seen = std::collections::HashSet::new();
        x.index_roots.retain_mut(|r| {
            *r = r.trim().to_owned();
            r.len() <= 4096 && !r.chars().any(char::is_control) && Path::new(r.as_str()).is_absolute() && seen.insert(r.clone())
        });
        x.index_roots.truncate(16);
        let mut seen = std::collections::HashSet::new();
        x.index_excluded.retain_mut(|n| {
            *n = n.trim().to_owned();
            !n.is_empty() && n.len() <= 255 && !n.contains(['/', '\\']) && !n.chars().any(char::is_control) && seen.insert(n.to_lowercase())
        });
        x.index_excluded.truncate(200);
        x.index_refresh_hours = x.index_refresh_hours.clamp(1, 168);
        let s = &mut self.session;
        for (tabs, groups) in [(&mut s.left, &mut s.left_groups), (&mut s.right, &mut s.right_groups)] {
            groups.resize(tabs.len(), String::new());
            let (kept, marks): (Vec<String>, Vec<String>) = tabs
                .drain(..)
                .zip(groups.drain(..))
                .take(32)
                .filter(|(t, _)| !t.is_empty() && t.len() <= 4096)
                .map(|(t, g)| (t, if valid_group_mark(&g) { g } else { String::new() }))
                .unzip();
            *tabs = kept;
            *groups = if marks.iter().all(String::is_empty) { Vec::new() } else { marks };
        }
        self
    }
}

/// Fecha `AAAA-MM-DD` con mes y día en rango, o vacía.
fn valid_iso_date(date: &str) -> bool {
    let b = date.as_bytes();
    if b.is_empty() {
        return true;
    }
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !date.chars().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
        return false;
    }
    let month: u32 = date[5..7].parse().unwrap_or(0);
    let day: u32 = date[8..10].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

/// Marca de grupo de una pestaña guardada: `<número>:row` o `<número>:column`.
fn valid_group_mark(mark: &str) -> bool {
    mark.split_once(':').is_some_and(|(id, dir)| (1..=9).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) && matches!(dir, "row" | "column"))
}

/// Ajustes leídos, las claves que se descartaron por traer un valor que no vale (`*` si el
/// fichero no es TOML) y si el fichero aún no existía (primer arranque).
pub struct Loaded {
    pub settings: Settings,
    pub dropped: Vec<String>,
    pub fresh: bool,
}

pub fn load(path: &Path) -> Settings {
    read(path).settings
}

/// Lee `settings.toml` sin perder lo bueno: si una clave trae un valor de tipo erróneo, solo
/// esa vuelve a su valor por defecto; en una lista se descarta solo el elemento que falla.
pub fn read(path: &Path) -> Loaded {
    match fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(_) => Loaded { settings: Settings::default().normalized(), dropped: Vec::new(), fresh: !path.exists() },
    }
}

/// Como `read`, y además guarda una copia `settings.toml.bad` del fichero si se descartó algo,
/// antes de que el siguiente guardado lo sobrescriba.
pub fn read_keeping_bad(path: &Path) -> Loaded {
    let loaded = read(path);
    if !loaded.dropped.is_empty() {
        let _ = fs::copy(path, path.with_extension("toml.bad"));
    }
    loaded
}

fn parse(text: &str) -> Loaded {
    if let Ok(settings) = toml::from_str::<Settings>(text) {
        return Loaded { settings: settings.normalized(), dropped: Vec::new(), fresh: false };
    }
    let Ok(user) = text.parse::<toml::Table>() else {
        return Loaded { settings: Settings::default().normalized(), dropped: vec!["*".into()], fresh: false };
    };
    let mut kept = toml::Table::new();
    let mut dropped = Vec::new();
    for (key, value) in user {
        keep(&mut kept, vec![key], value, &mut dropped);
    }
    let settings = toml::Value::Table(kept).try_into::<Settings>().unwrap_or_default();
    Loaded { settings: settings.normalized(), dropped, fresh: false }
}

/// Añade `value` en `path` si los ajustes siguen leyéndose; si no, entra en tablas y listas
/// para quedarse con lo que sí vale y anota lo que no.
fn keep(root: &mut toml::Table, path: Vec<String>, value: toml::Value, dropped: &mut Vec<String>) {
    let mut trial = root.clone();
    place(&mut trial, &path, value.clone());
    if fits(&trial) {
        *root = trial;
        return;
    }
    let empty = match &value {
        toml::Value::Table(_) => toml::Value::Table(toml::Table::new()),
        toml::Value::Array(_) => toml::Value::Array(Vec::new()),
        _ => {
            dropped.push(path.join("."));
            return;
        }
    };
    let mut trial = root.clone();
    place(&mut trial, &path, empty);
    if !fits(&trial) {
        dropped.push(path.join("."));
        return;
    }
    *root = trial;
    match value {
        toml::Value::Table(inner) => {
            for (key, item) in inner {
                let mut inner_path = path.clone();
                inner_path.push(key);
                keep(root, inner_path, item, dropped);
            }
        }
        toml::Value::Array(items) => {
            for (i, item) in items.into_iter().enumerate() {
                let mut trial = root.clone();
                if let Some(toml::Value::Array(list)) = slot(&mut trial, &path) {
                    list.push(item);
                }
                if fits(&trial) {
                    *root = trial;
                } else {
                    dropped.push(format!("{}[{i}]", path.join(".")));
                }
            }
        }
        _ => {}
    }
}

fn fits(table: &toml::Table) -> bool {
    toml::Value::Table(table.clone()).try_into::<Settings>().is_ok()
}

fn place(root: &mut toml::Table, path: &[String], value: toml::Value) {
    let Some((last, parents)) = path.split_last() else { return };
    let mut table = root;
    for key in parents {
        let entry = table.entry(key.clone()).or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let Some(inner) = entry.as_table_mut() else { return };
        table = inner;
    }
    table.insert(last.clone(), value);
}

fn slot<'a>(root: &'a mut toml::Table, path: &[String]) -> Option<&'a mut toml::Value> {
    let (last, parents) = path.split_last()?;
    let mut table = root;
    for key in parents {
        table = table.get_mut(key)?.as_table_mut()?;
    }
    table.get_mut(last)
}

/// Escribe en un fichero temporal y lo renombra, para no dejar nunca un `settings.toml` a medias.
pub fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    let text = toml::to_string_pretty(settings).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| crate::attrs::code(&e))?;
    }
    let tmp = path.with_extension("toml.tmp");
    let mut file = fs::File::create(&tmp).map_err(|e| crate::attrs::code(&e))?;
    file.write_all(text.as_bytes()).map_err(|e| crate::attrs::code(&e))?;
    file.sync_all().map_err(|e| crate::attrs::code(&e))?;
    fs::rename(&tmp, path).map_err(|e| crate::attrs::code(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn una_clave_con_un_valor_que_no_vale_no_borra_el_resto() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.toml");
        let text = r#"
pinned_files = ["/a", 7, "/b"]

[appearance]
palette = "nord"
font_size = "grande"

[[favorites]]
name = "Casa"
path = "/home/ana"

[[favorites]]
name = 3

[keys]
"dux.view" = "F3"
"#;
        fs::write(&path, text).unwrap();
        let loaded = read_keeping_bad(&path);
        assert_eq!(loaded.settings.appearance.palette, "nord", "lo bueno de la sección se conserva");
        assert_eq!(loaded.settings.appearance.font_size, Settings::default().appearance.font_size);
        assert_eq!(loaded.settings.favorites, vec![Favorite { name: "Casa".into(), path: "/home/ana".into() }]);
        assert_eq!(loaded.settings.pinned_files, vec!["/a".to_string(), "/b".to_string()]);
        assert_eq!(loaded.settings.keys.get("dux.view").map(String::as_str), Some("F3"));
        let mut dropped = loaded.dropped.clone();
        dropped.sort();
        assert_eq!(dropped, vec!["appearance.font_size", "favorites[1]", "pinned_files[1]"]);
        assert_eq!(fs::read_to_string(path.with_extension("toml.bad")).unwrap(), text, "copia antes de sobrescribir");

        fs::write(&path, "esto no es [toml").unwrap();
        let broken = read(&path);
        assert_eq!(broken.dropped, vec!["*"]);
        assert_eq!(broken.settings, Settings::default().normalized());

        save(&path, &loaded.settings).unwrap();
        assert!(read(&path).dropped.is_empty(), "lo guardado se vuelve a leer entero");
        assert!(!read(&path).fresh);
        assert!(read(&tmp.path().join("no-existe.toml")).fresh, "sin fichero: primer arranque");
    }

    #[test]
    fn guardar_y_cargar_conserva_los_ajustes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cfg").join("settings.toml");
        let mut s = Settings::default();
        s.appearance.palette = "nord".into();
        s.appearance.accent = "#88C0D0".into();
        s.keys.insert("dux.view.refresh".into(), "F5".into());
        s.session.left = vec!["/tmp".into()];

        save(&path, &s).unwrap();
        assert_eq!(load(&path), s);
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn la_cola_en_auto_sigue_la_recomendacion_y_en_manual_los_ajustes() {
        use dux_extras::media::Recommendation;
        let rec = Recommendation { same_device: 2, small_workers: 16 };
        let mut q = QueueSettings::default();
        assert_eq!(q.limits(rec, 3), QueueLimits { parallel_devices: 3, same_device: 1, small_workers: 16 }, "lotes a la vez desactivado");
        q.batches_parallel = true;
        assert_eq!(q.limits(rec, 3).same_device, 2);
        q.mode = "manual".into();
        q.parallel_devices = 5;
        q.small_workers = 7;
        assert_eq!(q.limits(rec, 3), QueueLimits { parallel_devices: 5, same_device: 1, small_workers: 7 });

        let mut s = Settings::default();
        s.queue = QueueSettings { mode: "rapido".into(), parallel_devices: 0, same_device: 99, small_workers: 0, batches_parallel: false };
        let s = s.normalized();
        assert_eq!((s.queue.mode.as_str(), s.queue.parallel_devices, s.queue.same_device, s.queue.small_workers), ("auto", 1, 8, 1));
    }

    #[test]
    fn grupos_de_la_sesion_siguen_alineados_con_sus_pestanas() {
        let mut s = Settings::default();
        s.session.left = vec!["/a".into(), "".into(), "/b".into(), "/c".into()];
        s.session.left_groups = vec!["1:row".into(), "1:row".into(), "1:row".into(), "x:diag".into()];
        s.session.right = vec!["/r".into()];
        let s = s.normalized();
        assert_eq!(s.session.left, vec!["/a", "/b", "/c"]);
        assert_eq!(s.session.left_groups, vec!["1:row", "1:row", ""]);
        assert!(s.session.right_groups.is_empty());
    }

    #[test]
    fn terminal_y_conexiones_se_normalizan() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.toml");
        fs::write(
            &path,
            r##"
[terminal]
font_family = "Mono } body"
font_size = 99
line_height = 20
theme = "arcoiris"
cursor_style = "bar"
cursor_blink = false
scrollback = 1

[connections]
auto_reconnect = false
reconnect_attempts = 0
reconnect_delay = 200
"##,
        )
        .unwrap();
        let s = load(&path);
        assert_eq!(s.terminal.font_family, "");
        assert_eq!(s.terminal.font_size, 32);
        assert_eq!(s.terminal.line_height, 100);
        assert_eq!(s.terminal.theme, "app");
        assert_eq!(s.terminal.cursor_style, "bar");
        assert!(!s.terminal.cursor_blink);
        assert_eq!(s.terminal.scrollback, 500);
        assert!(!s.connections.auto_reconnect);
        assert_eq!(s.connections.reconnect_attempts, 1);
        assert_eq!(s.connections.reconnect_delay, 60);
        assert!(s.connections.restore_remote, "lo que falta toma su valor por defecto");
    }

    #[test]
    fn un_fichero_ausente_o_roto_da_los_valores_por_defecto() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(load(&tmp.path().join("no-existe.toml")), Settings::default());
        let broken = tmp.path().join("roto.toml");
        fs::write(&broken, "esto no es = = toml [").unwrap();
        assert_eq!(load(&broken), Settings::default());
    }

    #[test]
    fn los_valores_invalidos_vuelven_a_su_defecto_y_los_validos_se_respetan() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.toml");
        fs::write(
            &path,
            r##"
[appearance]
mode = "morado"
palette = "tokyo"
accent = "rojo; }"
font_family = "Arial; } body { display:none"
font_size = 200
icon_size = 99
row_height = 2

[panels]
sort = "color"
show_hidden = true

[keys]
"dux.tab.new" = "Ctrl+T"
"otra.cosa" = "X"

[[syncs]]
name = "Fotos"
left = "/home/a/fotos"
right = "sftp://yo@nas/fotos"
mode = "borrar_todo"
by_content = true

[[syncs]]
name = "sin destino"
left = "/home/a"

[[column_sets]]
name = "  Fotos  "
columns = ["size", "comment", "size", "color", "date"]

[[column_sets]]
name = "fotos"
columns = ["ext"]

[[column_sets]]
name = ""
columns = ["ext"]

[[view_modes]]
mask = "/home/*/Fotos/**"
set = "Fotos"

[[view_modes]]
mask = "/srv/**"
set = "no existe"

[[buttons]]
title = "Editar"
program = "code"
args = "%P%N"
icon = "Pencil"

[[buttons]]
title = "-"

[[buttons]]
title = "Copiar"
command = "dux.ops.copy"
program = "rm"

[[buttons]]
title = "nada"
command = "rm -rf"

[[rename_presets]]
name = "Fotos"
name_template = "[YMD]_[C]"
counter_digits = 99
case = "raro"

[[rename_presets]]
name = "fotos"

[[searches]]
name = "  Fotos grandes  "
mask = "*.jpg"
kind = "todo"
depth = 900
dupes = true
date_mode = "between"
date_from = "2026-02-30x"
date_to = "2026-12-31"
newer_unit = "siglos"
readonly = "quizá"
min_size = 2
max_size = -1.5
size_unit = "PB"

[[searches]]
name = "fotos grandes"

[[searches]]
name = "mala"
text = "a\u0007b"

[[user_menu]]
title = "malo"
program = "a\nb"
"##,
        )
        .unwrap();

        let s = load(&path);
        assert_eq!(s.appearance.mode, "system");
        assert_eq!(s.appearance.palette, "tokyo");
        assert_eq!(s.appearance.accent, "");
        assert_eq!(s.appearance.font_family, "");
        assert_eq!((s.appearance.font_size, s.appearance.row_height, s.appearance.icon_size), (22, 18, 32));
        assert_eq!(s.panels.sort, "name");
        assert!(s.panels.show_hidden);
        assert_eq!(s.keys.len(), 1);
        assert_eq!(s.column_sets.len(), 1, "sin nombre o con nombre repetido no se guarda");
        assert_eq!((s.column_sets[0].name.as_str(), s.column_sets[0].columns.clone()), ("Fotos", vec!["size".to_owned(), "comment".to_owned(), "date".to_owned()]));
        assert_eq!(s.view_modes.len(), 1, "un modo de vista necesita un juego existente");
        assert_eq!(s.buttons.len(), 3, "sin comando válido ni programa no se guarda");
        assert_eq!((s.buttons[0].program.as_str(), s.buttons[0].icon.as_str()), ("code", ""));
        assert!(s.buttons[1].is_separator());
        assert_eq!((s.buttons[2].command.as_str(), s.buttons[2].program.as_str()), ("dux.ops.copy", ""));
        assert!(s.user_menu.is_empty(), "un programa con caracteres de control se descarta");
        assert_eq!(s.rename_presets.len(), 1, "nombre repetido sin distinguir mayúsculas");
        assert_eq!((s.rename_presets[0].counter_digits, s.rename_presets[0].case.as_str(), s.rename_presets[0].ext_template.as_str()), (20, "unchanged", "[E]"));
        assert!(s.keys.contains_key("dux.tab.new"));
        assert!(s.interface.menu_bar);
        assert_eq!(s.searches.len(), 2, "nombre repetido sin distinguir mayúsculas");
        assert_eq!((s.searches[0].name.as_str(), s.searches[0].kind.as_str(), s.searches[0].depth, s.searches[0].dupes), ("Fotos grandes", "both", Some(64), true));
        let q = &s.searches[0];
        assert_eq!((q.date_mode.as_str(), q.date_from.as_str(), q.date_to.as_str()), ("between", "", "2026-12-31"), "fecha mal formada se vacía");
        assert_eq!((q.newer_unit.as_str(), q.readonly.as_str()), ("days", "any"));
        assert_eq!((q.min_size, q.max_size, q.size_unit.as_str()), (Some(2.0), None, "KB"), "tamaño negativo y unidad desconocida");
        assert_eq!((s.searches[1].name.as_str(), s.searches[1].text.as_str()), ("mala", ""), "texto con caracteres de control se vacía");
        assert_eq!(s.syncs.len(), 1, "sin las dos carpetas no se guarda");
        assert_eq!((s.syncs[0].name.as_str(), s.syncs[0].mode.as_str()), ("Fotos", "left_to_right"));
        assert!(s.syncs[0].by_content && s.syncs[0].recursive);
    }

    #[test]
    fn los_ajustes_del_indice_se_sanean() {
        let mut s = Settings::default();
        assert!(!s.search.index_enabled);
        assert!(s.search.index_excluded.contains(&"node_modules".to_owned()));
        s.search.index_roots = vec![" /datos ".into(), "relativa".into(), "/datos".into(), "/con\ncontrol".into()];
        s.search.index_excluded = vec!["Build".into(), "build".into(), "a/b".into(), " ".into(), ".git".into()];
        s.search.index_refresh_hours = 0;
        let n = s.normalized().search;
        assert_eq!(n.index_roots, vec!["/datos".to_owned()]);
        assert_eq!(n.index_excluded, vec!["Build".to_owned(), ".git".to_owned()]);
        assert_eq!(n.index_refresh_hours, 1);
    }
}
