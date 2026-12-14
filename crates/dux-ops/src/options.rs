//! Opciones de un trabajo: diario, verificación, límite de velocidad, atributos, `fsync`,
//! pregunta por conflicto e inyección de fallos para las pruebas.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crate::control::{Control, Halt};

pub const DEFAULT_CHECKPOINT: u64 = 16 * 1024 * 1024;

/// Lo que se le enseña a quien decide un conflicto: el origen y lo que ya hay en el destino.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictInfo {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_size: u64,
    pub dst_size: u64,
    pub src_modified: Option<SystemTime>,
    pub dst_modified: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Skip,
    Overwrite,
    KeepBoth,
    /// Escribir con otro nombre en la misma carpeta. El nombre se valida (un solo componente,
    /// sin separadores ni `..`); si no vale, el elemento falla con `invalid_name`. Si el nombre
    /// nuevo también existe, se vuelve a preguntar.
    Rename(String),
    /// Cancela el trabajo entero, igual que `Control::cancel`.
    Cancel,
}

/// Respuesta a un conflicto. Con `apply_to_all` la decisión se repite en los conflictos que
/// queden sin volver a preguntar; solo vale para `Skip`, `Overwrite` y `KeepBoth`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictAnswer {
    pub decision: Decision,
    pub apply_to_all: bool,
}

impl From<Decision> for ConflictAnswer {
    fn from(decision: Decision) -> Self {
        Self { decision, apply_to_all: false }
    }
}

/// Fallo inyectado para las pruebas: aborta el trabajo dejando temporales y diario tal cual,
/// como si el proceso hubiera muerto. No tiene uso fuera de las pruebas.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fault {
    /// Abortar al alcanzar estos bytes escritos.
    pub abort_after_bytes: Option<u64>,
    /// Abortar al terminar este número de elementos.
    pub abort_after_files: Option<u64>,
    /// Estropear el primer byte de cada temporal antes de verificarlo.
    pub corrupt_before_verify: bool,
}

pub struct Options<'a> {
    /// Carpeta donde escribir el diario del trabajo (se crea si falta). Sin ella no hay diario
    /// ni reanudación.
    pub journal_dir: Option<PathBuf>,
    /// Releer cada fichero copiado y comparar su BLAKE3 con el del origen.
    pub verify: bool,
    /// Bytes por segundo como máximo. `None` o `Some(0)`: sin límite.
    pub rate_limit: Option<u64>,
    /// Conservar permisos y fecha de modificación (y en Windows el atributo de oculto).
    pub preserve_attributes: bool,
    /// `fsync` de cada fichero y de su carpeta antes de darlo por terminado. `None`: activado
    /// solo cuando hay diario.
    pub sync: Option<bool>,
    /// No escribir los bloques que son todo ceros, para que el destino quede disperso. Con un
    /// origen que ya es disperso se hace siempre.
    pub sparse: bool,
    /// Cada cuántos bytes de un fichero grande se anota en el diario un punto desde el que
    /// reanudar.
    pub checkpoint_bytes: u64,
    /// Quién decide cuando la política es `Conflict::Ask`. Sin él, `Ask` omite.
    pub on_conflict: Option<&'a mut dyn FnMut(&ConflictInfo) -> ConflictAnswer>,
    pub fault: Option<Fault>,
    /// Qué elemento de primer nivel (índice en `sources`) se hace a continuación; `None` termina
    /// el trabajo. Los índices fuera de rango o ya hechos se ignoran. Sin él, en orden.
    pub next_item: Option<&'a mut dyn FnMut() -> Option<usize>>,
    /// Se llama al terminar cada elemento de primer nivel de copiar o mover.
    pub on_item: Option<&'a mut dyn FnMut(&ItemEnd)>,
    /// Recuento ya hecho con [`crate::plan`] para no volver a recorrer los orígenes al copiar.
    /// Se ignora si no tiene un total por origen.
    pub planned: Option<Vec<ItemTotals>>,
    /// Hilos para los ficheros pequeños de una carpeta. 1 (o 0): de uno en uno. Sin efecto con
    /// verificación, límite de velocidad, copia dispersa o fallos inyectados.
    pub small_threads: usize,
}

/// Ficheros y bytes de un elemento de primer nivel (una carpeta cuenta todo lo que tiene dentro).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ItemTotals {
    pub files: u64,
    pub bytes: u64,
}

/// Cómo terminó un elemento de primer nivel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemResult {
    Done,
    /// Se omitió entero o en parte (conflicto, mismo sitio).
    Skipped,
    /// Falló algo dentro; el código es el del primer fallo.
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemEnd {
    pub index: usize,
    pub result: ItemResult,
    /// Bytes escritos para este elemento.
    pub bytes: u64,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            journal_dir: None,
            verify: false,
            rate_limit: None,
            preserve_attributes: true,
            sync: None,
            sparse: false,
            checkpoint_bytes: DEFAULT_CHECKPOINT,
            on_conflict: None,
            fault: None,
            next_item: None,
            on_item: None,
            planned: None,
            small_threads: 1,
        }
    }
}

#[derive(Default)]
pub(crate) struct FaultState {
    bytes_left: Option<u64>,
    files_left: Option<u64>,
    pub corrupt: bool,
}

impl FaultState {
    pub fn new(fault: Option<Fault>) -> Self {
        let fault = fault.unwrap_or_default();
        Self { bytes_left: fault.abort_after_bytes, files_left: fault.abort_after_files, corrupt: fault.corrupt_before_verify }
    }

    pub fn wrote(&mut self, bytes: u64) -> Result<(), Halt> {
        Self::spend(&mut self.bytes_left, bytes)
    }

    /// Sin fallos inyectados.
    pub fn idle(&self) -> bool {
        self.bytes_left.is_none() && self.files_left.is_none() && !self.corrupt
    }

    pub fn item_done(&mut self) -> Result<(), Halt> {
        Self::spend(&mut self.files_left, 1)
    }

    fn spend(left: &mut Option<u64>, amount: u64) -> Result<(), Halt> {
        if let Some(left) = left {
            if *left <= amount {
                return Err(Halt::Aborted);
            }
            *left -= amount;
        }
        Ok(())
    }
}

/// Cubo de fichas: se rellena a `rate` bytes por segundo hasta una décima de segundo de ráfaga.
/// Quien escribe saca fichas antes de cada bloque y, si se queda en deuda, espera lo que tarde
/// en saldarse; la espera se corta al cancelar y se alarga mientras dure una pausa.
pub(crate) struct Limiter {
    rate: f64,
    burst: f64,
    tokens: f64,
    last: Instant,
}

impl Limiter {
    pub fn new(rate: Option<u64>) -> Option<Self> {
        let rate = rate.filter(|r| *r > 0)? as f64;
        Some(Self { rate, burst: rate / 10.0, tokens: 0.0, last: Instant::now() })
    }

    /// Tamaño de bloque con el que el límite se nota suave: una décima de segundo de datos.
    pub fn chunk(&self, max: usize) -> usize {
        ((self.rate / 10.0) as usize).clamp(4096, max.max(4096))
    }

    pub fn take(&mut self, bytes: u64, control: &Control) -> Result<(), Halt> {
        let now = Instant::now();
        self.tokens = (self.tokens + now.duration_since(self.last).as_secs_f64() * self.rate).min(self.burst);
        self.last = now;
        self.tokens -= bytes as f64;
        if self.tokens < 0.0 {
            control.sleep(Duration::from_secs_f64(-self.tokens / self.rate))?;
        }
        Ok(())
    }
}

/// Un nombre de fichero suelto: ni vacío, ni `.`/`..`, ni con separadores o caracteres nulos.
pub(crate) fn valid_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return false;
    }
    #[cfg(windows)]
    if name.contains(['<', '>', ':', '"', '|', '?', '*']) || name.chars().any(|c| c.is_control()) || name.ends_with([' ', '.']) {
        return false;
    }
    true
}
