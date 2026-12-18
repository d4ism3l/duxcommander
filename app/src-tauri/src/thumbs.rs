//! Miniaturas para la vista de miniaturas, servidas por el protocolo `thumb://`.
//!
//! Orden de trabajo de cada miniatura: caché estándar del escritorio (`~/.cache/thumbnails`, la
//! misma que usan Nautilus o Nemo, válida si su `Thumb::MTime` coincide), imagen decodificada
//! dentro de la aplicación (`dux-view`) y, si está permitido, el generador del sistema que declara
//! el tipo MIME del fichero (`/usr/share/thumbnailers`) o `ffmpeg` para vídeo. Lo generado se
//! guarda en esa caché. Un número fijo de hilos atiende primero lo último que se pidió (lo que
//! está en pantalla) y la cola descarta lo más antiguo cuando crece demasiado.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use md5::{Digest, Md5};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const MAX_QUEUE: usize = 256;
const EXTERNAL_TIMEOUT: Duration = Duration::from_secs(10);
const NATIVE: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "jfif"];

/// Caracteres que GLib deja sin escapar en una URI `file://`; así el md5 coincide con el de otros programas.
const URI_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-').remove(b'.').remove(b'_').remove(b'~')
    .remove(b'!').remove(b'$').remove(b'&').remove(b'\'').remove(b'(').remove(b')')
    .remove(b'*').remove(b'+').remove(b',').remove(b'=').remove(b':').remove(b'@').remove(b'/');

/// Opciones que llegan en la URL de cada miniatura (salen de los ajustes de la interfaz).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opts {
    /// Lado pedido; se genera a 128 (`normal`) o a 256 (`large`) para compartir caché.
    pub px: u32,
    pub external: bool,
    pub cache: bool,
    /// No guardar en la caché miniaturas de rutas cifradas o de red.
    pub private: bool,
    pub max_bytes: u64,
}

impl Opts {
    fn bucket(&self) -> (u32, &'static str) {
        if self.px > 128 { (256, "large") } else { (128, "normal") }
    }
}

/// Respuesta: PNG o código HTTP de error.
pub type Reply = Box<dyn FnOnce(Result<Vec<u8>, u16>) + Send>;

struct Job {
    path: PathBuf,
    opts: Opts,
    reply: Reply,
}

/// Cola de miniaturas con sus hilos y las que ya fallaron (para no reintentarlas).
pub struct Thumbs {
    queue: Mutex<Vec<Job>>,
    ready: Condvar,
    failed: Mutex<HashSet<(PathBuf, i64)>>,
    started: OnceLock<()>,
    cache_root: Option<PathBuf>,
}

impl Thumbs {
    /// `cache_root`: carpeta que contiene `normal/` y `large/`; `None` desactiva la caché en disco.
    pub fn new(cache_root: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self { queue: Mutex::new(Vec::new()), ready: Condvar::new(), failed: Mutex::new(HashSet::new()), started: OnceLock::new(), cache_root })
    }

    /// Encola una miniatura; arranca los hilos la primera vez.
    pub fn request(self: &Arc<Self>, path: PathBuf, opts: Opts, reply: Reply) {
        self.started.get_or_init(|| {
            let workers = std::thread::available_parallelism().map(|n| n.get() / 2).unwrap_or(2).clamp(2, 4);
            for _ in 0..workers {
                let me = Arc::clone(self);
                std::thread::spawn(move || me.work());
            }
        });
        let dropped = {
            let mut queue = self.queue.lock().unwrap();
            queue.push(Job { path, opts, reply });
            if queue.len() > MAX_QUEUE { Some(queue.remove(0)) } else { None }
        };
        self.ready.notify_one();
        if let Some(old) = dropped {
            (old.reply)(Err(503));
        }
    }

    fn work(&self) {
        loop {
            let job = {
                let mut queue = self.queue.lock().unwrap();
                loop {
                    if let Some(job) = queue.pop() {
                        break job;
                    }
                    queue = self.ready.wait(queue).unwrap();
                }
            };
            let result = self.make(&job.path, job.opts);
            (job.reply)(result);
        }
    }

    fn make(&self, path: &Path, opts: Opts) -> Result<Vec<u8>, u16> {
        let meta = fs::metadata(path).map_err(|_| 404u16)?;
        if !meta.is_file() {
            return Err(404);
        }
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
        let key = (path.to_path_buf(), mtime);
        if self.failed.lock().unwrap().contains(&key) {
            return Err(404);
        }
        let root = self.cache_root.as_deref().filter(|_| opts.cache && !(opts.private && is_private(path)));
        match thumbnail(path, meta.len(), mtime, opts, root) {
            Some(png) => Ok(png),
            None => {
                self.failed.lock().unwrap().insert(key);
                Err(404)
            }
        }
    }
}

/// Carpeta estándar de miniaturas: `$XDG_CACHE_HOME/thumbnails` o `~/.cache/thumbnails`.
pub fn shared_cache_root(home: &Path) -> PathBuf {
    match std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("thumbnails"),
        None => home.join(".cache").join("thumbnails"),
    }
}

/// URI `file://` de una ruta absoluta, escapada como lo hace GLib.
pub fn file_uri(path: &Path) -> String {
    format!("file://{}", utf8_percent_encode(&path.to_string_lossy(), URI_SET))
}

fn md5_hex(text: &str) -> String {
    Md5::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn extension(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Genera (o recupera de la caché) la miniatura de `path`.
fn thumbnail(path: &Path, size: u64, mtime: i64, opts: Opts, cache_root: Option<&Path>) -> Option<Vec<u8>> {
    let (px, bucket) = opts.bucket();
    let uri = file_uri(path);
    let cached = cache_root.map(|root| root.join(bucket).join(format!("{}.png", md5_hex(&uri))));
    if let Some(file) = &cached
        && let Ok(bytes) = fs::read(file)
        && png_text(&bytes, "Thumb::MTime").as_deref() == Some(mtime.to_string().as_str())
    {
        return Some(bytes);
    }
    let ext = extension(path);
    let mut png = None;
    if NATIVE.contains(&ext.as_str()) && size <= opts.max_bytes {
        png = decode(path, px);
    }
    if png.is_none() && opts.external {
        png = external(path, &uri, &ext, px);
    }
    let png = with_text(&png?, &[("Thumb::URI", &uri), ("Thumb::MTime", &mtime.to_string()), ("Thumb::Size", &size.to_string())])?;
    if let Some(file) = cached {
        store(&file, &png);
    }
    Some(png)
}

/// Guarda en la caché pasando por un temporal (ficheros 0600 y carpetas 0700, como pide la especificación).
fn store(file: &Path, png: &[u8]) {
    let Some(dir) = file.parent() else { return };
    if crate::dirs::create_private_dir(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!(".dux-{}-{}.png", std::process::id(), next_id()));
    let written = (|| {
        let mut options = fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut out = options.open(&tmp)?;
        out.write_all(png)?;
        fs::rename(&tmp, file)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Valor de un bloque `tEXt` de un PNG, si lo tiene.
pub fn png_text(png: &[u8], key: &str) -> Option<String> {
    if png.len() < 8 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut at = 8;
    while at + 12 <= png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().ok()?) as usize;
        let kind = &png[at + 4..at + 8];
        let data = png.get(at + 8..at + 8 + len)?;
        if kind == b"tEXt"
            && let Some(split) = data.iter().position(|b| *b == 0)
            && &data[..split] == key.as_bytes()
        {
            return Some(String::from_utf8_lossy(&data[split + 1..]).into_owned());
        }
        if kind == b"IEND" {
            break;
        }
        at += 12 + len;
    }
    None
}

/// El mismo PNG con bloques `tEXt` añadidos tras la cabecera; `None` si no es un PNG.
pub fn with_text(png: &[u8], texts: &[(&str, &str)]) -> Option<Vec<u8>> {
    const HEAD: usize = 8 + 25;
    if png.len() < HEAD || &png[..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return None;
    }
    let mut out = Vec::with_capacity(png.len() + 256);
    out.extend_from_slice(&png[..HEAD]);
    for (key, value) in texts {
        let mut body = Vec::with_capacity(4 + key.len() + 1 + value.len());
        body.extend_from_slice(b"tEXt");
        body.extend_from_slice(key.as_bytes());
        body.push(0);
        body.extend_from_slice(value.as_bytes());
        out.extend_from_slice(&((body.len() - 4) as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
    }
    out.extend_from_slice(&png[HEAD..]);
    Some(out)
}

/// Generadores del sistema y tipos MIME por extensión, leídos una sola vez.
struct System {
    mime_by_ext: HashMap<String, String>,
    exec_by_mime: HashMap<String, Vec<String>>,
    ffmpeg: Option<PathBuf>,
}

pub(crate) fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(home) => dirs.push(PathBuf::from(home)),
        None => dirs.push(crate::roots::home_dir().join(".local/share")),
    }
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    dirs.extend(system.split(':').filter(|d| !d.is_empty()).map(PathBuf::from));
    dirs
}

pub(crate) fn find_program(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        return Some(PathBuf::from(name)).filter(|p| p.is_file());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Lee `globs2` (`peso:mime:*.ext`); se queda con el primer tipo de cada extensión (el de más peso).
fn parse_globs(text: &str, into: &mut HashMap<String, String>) {
    for line in text.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(_), Some(mime), Some(glob)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let glob = glob.split(':').next().unwrap_or(glob);
        if let Some(ext) = glob.strip_prefix("*.")
            && !ext.is_empty()
            && ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '+')
        {
            into.entry(ext.to_lowercase()).or_insert_with(|| mime.to_owned());
        }
    }
}

/// Lee un `.thumbnailer`: su `Exec` partido en argumentos y sus tipos MIME, si su programa existe.
fn parse_thumbnailer(text: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut exec = None;
    let mut try_exec = None;
    let mut mimes = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("Exec=") {
            exec = Some(v.to_owned());
        } else if let Some(v) = line.strip_prefix("TryExec=") {
            try_exec = Some(v.to_owned());
        } else if let Some(v) = line.strip_prefix("MimeType=") {
            mimes = v.split(';').map(str::trim).filter(|m| !m.is_empty()).map(str::to_owned).collect();
        }
    }
    let args = split_exec(&exec?);
    let program = try_exec.unwrap_or_else(|| args.first().cloned().unwrap_or_default());
    find_program(&program)?;
    (!args.is_empty() && !mimes.is_empty()).then_some((args, mimes))
}

/// Parte una línea `Exec` en argumentos respetando comillas dobles.
fn split_exec(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

/// Tipo MIME por la extensión (`globs2` del sistema), en minúsculas.
pub(crate) fn mime_of_ext(ext: &str) -> Option<String> {
    system().mime_by_ext.get(&ext.to_lowercase()).cloned()
}

fn system() -> &'static System {
    static SYSTEM: OnceLock<System> = OnceLock::new();
    SYSTEM.get_or_init(|| {
        let mut mime_by_ext = HashMap::new();
        let mut exec_by_mime = HashMap::new();
        for dir in data_dirs() {
            if let Ok(text) = fs::read_to_string(dir.join("mime/globs2")) {
                parse_globs(&text, &mut mime_by_ext);
            }
            let Ok(entries) = fs::read_dir(dir.join("thumbnailers")) else { continue };
            let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "thumbnailer")).collect();
            files.sort();
            for file in files {
                let Some((args, mimes)) = fs::read_to_string(&file).ok().as_deref().and_then(parse_thumbnailer) else { continue };
                for mime in mimes {
                    exec_by_mime.entry(mime).or_insert_with(|| args.clone());
                }
            }
        }
        System { mime_by_ext, exec_by_mime, ffmpeg: find_program("ffmpeg") }
    })
}

/// Variables de entorno que se pasan a los generadores externos; el resto no se hereda.
const EXTERNAL_ENV: [&str; 8] = ["PATH", "HOME", "LANG", "LC_ALL", "LC_CTYPE", "XDG_DATA_DIRS", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"];

/// CPU y tamaño de fichero máximos de un generador externo.
#[cfg(unix)]
const EXTERNAL_CPU_SECS: u64 = 30;
#[cfg(unix)]
const EXTERNAL_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Lanza `args` sin shell, con el entorno mínimo y topes de CPU, tamaño de fichero y volcados,
/// y lo mata si pasa de `EXTERNAL_TIMEOUT`.
fn run(args: &[String]) -> bool {
    let Some((program, rest)) = args.split_first() else { return false };
    let mut command = Command::new(program);
    command.args(rest).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).env_clear();
    for name in EXTERNAL_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: entre fork y exec solo se llama a setrlimit, que es seguro en ese punto
        // (async-signal-safe) y no reserva memoria.
        unsafe {
            command.pre_exec(|| {
                let set = |resource, value: u64| {
                    let limit = libc::rlimit { rlim_cur: value as libc::rlim_t, rlim_max: value as libc::rlim_t };
                    libc::setrlimit(resource, &limit);
                };
                set(libc::RLIMIT_CPU, EXTERNAL_CPU_SECS);
                set(libc::RLIMIT_FSIZE, EXTERNAL_FILE_BYTES);
                set(libc::RLIMIT_CORE, 0);
                Ok(())
            });
        }
    }
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < EXTERNAL_TIMEOUT => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Miniatura PNG de `path` que cabe en `px`, decodificada en el proceso auxiliar aislado.
fn decode(path: &Path, px: u32) -> Option<Vec<u8>> {
    let work = tempfile::Builder::new().prefix("dux-thumb-").tempdir().ok()?;
    let out = work.path().join("mini.png");
    let request = dux_sandbox::Request::Image { path: path.to_path_buf(), max_px: px, purpose: dux_sandbox::ImagePurpose::Thumbnail, out: out.clone() };
    dux_sandbox::call_code(&request, &std::sync::atomic::AtomicBool::new(false), &mut |_| {}).ok()?;
    fs::read(&out).ok()
}

/// Lo que dejó un generador externo, decodificado otra vez y reducido en el proceso auxiliar.
fn read_output(out: &Path, px: u32) -> Option<Vec<u8>> {
    let png = decode(out, px);
    let _ = fs::remove_file(out);
    png
}

/// Miniatura con el generador del sistema para el MIME del fichero o, para vídeo, con `ffmpeg`.
fn external(path: &Path, uri: &str, ext: &str, px: u32) -> Option<Vec<u8>> {
    let sys = system();
    let mime = sys.mime_by_ext.get(ext);
    let work = tempfile::Builder::new().prefix("dux-thumb-").tempdir().ok()?;
    let out = work.path().join("thumb.png");
    let input = path.to_string_lossy();
    let output = out.to_string_lossy();
    if let Some(template) = mime.and_then(|m| sys.exec_by_mime.get(m)) {
        let args: Vec<String> = template
            .iter()
            .map(|a| a.replace("%%", "\u{0}").replace("%i", &input).replace("%u", uri).replace("%o", &output).replace("%s", &px.to_string()).replace('\u{0}', "%"))
            .collect();
        if run(&args)
            && let Some(png) = read_output(&out, px)
        {
            return Some(png);
        }
        let _ = fs::remove_file(&out);
    }
    let is_video = mime.is_some_and(|m| m.starts_with("video/")) || dux_core::category::category_for_ext(ext).as_str() == "video";
    let ffmpeg = sys.ffmpeg.as_ref().filter(|_| is_video)?;
    let scale = format!("scale={px}:{px}:force_original_aspect_ratio=decrease");
    for seek in ["3", "0"] {
        let args = [ffmpeg.to_string_lossy().into_owned(), "-v".into(), "error".into(), "-y".into(), "-ss".into(), seek.into(), "-i".into(), input.to_string(), "-frames:v".into(), "1".into(), "-vf".into(), scale.clone(), output.to_string()];
        if run(&args)
            && let Some(png) = read_output(&out, px)
        {
            return Some(png);
        }
    }
    let _ = fs::remove_file(&out);
    None
}

/// Sistemas de ficheros de red, FUSE (sshfs, gvfs, rclone y los cifrados gocryptfs, encfs,
/// cryfs) y eCryptfs, por su número mágico de `statfs`.
#[cfg(target_os = "linux")]
const PRIVATE_FS: [i64; 10] = [
    0x6969,            // NFS
    0x517B,            // SMB
    0xFF53_4D42,       // CIFS
    0xFE53_4D42,       // SMB2
    0x6573_5546,       // FUSE
    0xF15F,            // eCryptfs
    0x0102_1997,       // 9P
    0x00C3_6400,       // Ceph
    0x5346_414F,       // AFS
    0x0BD0_0BD0,       // Lustre
];

/// Si `path` está en una carpeta cifrada (fscrypt, eCryptfs, FUSE) o de red, cuya miniatura no
/// debe quedar en la caché del escritorio, que no está cifrada.
#[cfg(target_os = "linux")]
pub fn is_private(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return true };
    // SAFETY: las estructuras son de salida y viven durante la llamada; la ruta acaba en NUL.
    let (fs_type, encrypted) = unsafe {
        let mut fs: libc::statfs = std::mem::zeroed();
        if libc::statfs(c_path.as_ptr(), &mut fs) != 0 {
            return true;
        }
        let mut st: libc::statx = std::mem::zeroed();
        let encrypted = libc::statx(libc::AT_FDCWD, c_path.as_ptr(), 0, libc::STATX_BASIC_STATS, &mut st) == 0
            && st.stx_attributes_mask & libc::STATX_ATTR_ENCRYPTED as u64 != 0
            && st.stx_attributes & libc::STATX_ATTR_ENCRYPTED as u64 != 0;
        (fs.f_type as i64, encrypted)
    };
    encrypted || PRIVATE_FS.contains(&fs_type)
}

#[cfg(not(target_os = "linux"))]
pub fn is_private(_path: &Path) -> bool {
    false
}

/// Lee las opciones de la consulta de la URL (`s`, `x`, `c`, `m`).
pub fn parse_opts(query: &str) -> Opts {
    let mut opts = Opts { px: 128, external: false, cache: true, private: true, max_bytes: 50 * 1024 * 1024 };
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "s" => opts.px = value.parse().unwrap_or(128).clamp(32, 256),
            "x" => opts.external = value == "1",
            "c" => opts.cache = value == "1",
            "p" => opts.private = value == "1",
            "m" => opts.max_bytes = value.parse::<u64>().unwrap_or(50).clamp(1, 1024) * 1024 * 1024,
            _ => {}
        }
    }
    opts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(w, h, image::Rgb([10, 200, 30])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn la_uri_y_su_md5_son_las_del_escritorio() {
        let uri = file_uri(Path::new("/home/yo/Vídeos/Mi peli (2024) [x]#1; fin.mp4"));
        assert_eq!(uri, "file:///home/yo/V%C3%ADdeos/Mi%20peli%20(2024)%20%5Bx%5D%231%3B%20fin.mp4");
        assert_eq!(md5_hex("file:///home/yo/a.png"), format!("{:x}", Md5::digest(b"file:///home/yo/a.png")));
    }

    #[test]
    fn los_textos_del_png_se_escriben_y_se_leen() {
        let base = png(4, 3);
        let tagged = with_text(&base, &[("Thumb::URI", "file:///x.png"), ("Thumb::MTime", "1700000000")]).unwrap();
        assert_eq!(png_text(&tagged, "Thumb::MTime").as_deref(), Some("1700000000"));
        assert_eq!(png_text(&tagged, "Thumb::URI").as_deref(), Some("file:///x.png"));
        assert_eq!(png_text(&tagged, "Otro"), None);
        let img = image::load_from_memory(&tagged).unwrap();
        assert_eq!((img.width(), img.height()), (4, 3));
        assert!(with_text(b"no", &[]).is_none());
    }

    #[test]
    fn genera_guarda_en_cache_y_reutiliza_si_no_cambia() {
        let tmp = tempfile::tempdir().unwrap();
        let photo = tmp.path().join("foto grande.png");
        fs::write(&photo, png(600, 300)).unwrap();
        let cache = tmp.path().join("thumbnails");
        let opts = Opts { px: 96, external: false, cache: true, private: false, max_bytes: 1 << 20 };
        let first = thumbnail(&photo, 1, 42, opts, Some(&cache)).unwrap();
        let img = image::load_from_memory(&first).unwrap();
        assert_eq!((img.width(), img.height()), (128, 64));
        let file = cache.join("normal").join(format!("{}.png", md5_hex(&file_uri(&photo))));
        assert_eq!(png_text(&fs::read(&file).unwrap(), "Thumb::MTime").as_deref(), Some("42"));
        fs::write(&photo, b"ya no es imagen").unwrap();
        assert_eq!(thumbnail(&photo, 1, 42, opts, Some(&cache)).unwrap(), first, "misma fecha: sale de la caché");
        assert!(thumbnail(&photo, 1, 43, opts, Some(&cache)).is_none(), "otra fecha: se regenera y falla");
        let big = Opts { px: 256, max_bytes: 0, ..opts };
        assert!(thumbnail(&tmp.path().join("foto grande.png"), 10, 1, big, None).is_none(), "pasa del tope de tamaño");
    }

    #[test]
    fn la_cola_responde_y_recuerda_los_fallos() {
        let tmp = tempfile::tempdir().unwrap();
        let photo = tmp.path().join("a.png");
        fs::write(&photo, png(20, 20)).unwrap();
        let broken = tmp.path().join("b.png");
        fs::write(&broken, b"roto").unwrap();
        let thumbs = Thumbs::new(None);
        let (tx, rx) = std::sync::mpsc::channel();
        let opts = Opts { px: 64, external: false, cache: false, private: false, max_bytes: 1 << 20 };
        for path in [photo.clone(), broken.clone(), tmp.path().join("no-existe.png"), broken.clone()] {
            let tx = tx.clone();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            thumbs.request(path, opts, Box::new(move |r| tx.send((name, r.map(|b| b.len()))).unwrap()));
        }
        let mut got: Vec<_> = (0..4).map(|_| rx.recv_timeout(Duration::from_secs(10)).unwrap()).collect();
        got.sort();
        assert!(got[0].0 == "a.png" && got[0].1.is_ok());
        assert_eq!(got[1], ("b.png".into(), Err(404)));
        assert_eq!(got[2], ("b.png".into(), Err(404)));
        assert_eq!(got[3], ("no-existe.png".into(), Err(404)));
        assert_eq!(thumbs.failed.lock().unwrap().len(), 1);
    }

    #[test]
    fn genera_miniatura_de_video_con_los_programas_del_sistema() {
        let Some(ffmpeg) = find_program("ffmpeg") else { return };
        let tmp = tempfile::tempdir().unwrap();
        let video = tmp.path().join("clip prueba.mp4");
        let made = Command::new(ffmpeg).args(["-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=10", "-t", "4", "-pix_fmt", "yuv420p"]).arg(&video).status().unwrap();
        assert!(made.success());
        let opts = Opts { px: 128, external: true, cache: false, private: false, max_bytes: 1 << 20 };
        let png = thumbnail(&video, 1, 7, opts, None).expect("miniatura de vídeo");
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!(img.width().max(img.height()), 128);
        assert_eq!(png_text(&png, "Thumb::MTime").as_deref(), Some("7"));
        assert!(thumbnail(&video, 1, 7, Opts { external: false, ..opts }, None).is_none(), "sin generadores externos no hay miniatura de vídeo");
    }

    #[test]
    fn lee_generadores_tipos_y_opciones() {
        let mut globs = HashMap::new();
        parse_globs("# comentario\n50:video/mp4:*.mp4\n50:video/x-matroska:*.mkv\n40:video/otro:*.mp4\n50:text/x-makefile:Makefile\n", &mut globs);
        assert_eq!(globs.get("mp4").map(String::as_str), Some("video/mp4"));
        assert_eq!(globs.get("mkv").map(String::as_str), Some("video/x-matroska"));
        assert_eq!(globs.len(), 2);
        assert_eq!(split_exec(r#"sh -c "uno dos" %i %o"#), vec!["sh", "-c", "uno dos", "%i", "%o"]);
        let entry = "[Thumbnailer Entry]\nTryExec=sh\nExec=sh -s %s %u %o\nMimeType=video/mp4;video/webm;\n";
        let (args, mimes) = parse_thumbnailer(entry).unwrap();
        assert_eq!(args, vec!["sh", "-s", "%s", "%u", "%o"]);
        assert_eq!(mimes, vec!["video/mp4", "video/webm"]);
        assert!(parse_thumbnailer("Exec=no-existe-este-programa %i\nMimeType=a/b;").is_none());
        assert_eq!(parse_opts("s=256&x=1&c=0&m=10&k=5"), Opts { px: 256, external: true, cache: false, private: true, max_bytes: 10 << 20 });
        assert_eq!(parse_opts("s=9999&p=0"), Opts { px: 256, external: false, cache: true, private: false, max_bytes: 50 << 20 });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn las_rutas_de_red_o_cifradas_no_van_a_la_cache() {
        assert!(is_private(Path::new("/no/existe/foto.png")), "sin poder comprobarlo se trata como privada");
        assert!(!is_private(Path::new("/proc/self/status")), "procfs no es de red ni cifrado");
    }
}
