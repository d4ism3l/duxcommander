//! Botón «Medir»: copia de verdad un juego de prueba a una carpeta oculta dentro de la ruta que
//! se mide, con el mismo motor que la cola, y saca de los tiempos los hilos para ficheros
//! pequeños y si al disco le compensa recibir dos copias grandes a la vez. Cada fichero se
//! asegura en disco (`fsync`) para medir el disco y no la memoria. Al acabar se borra todo.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dux_ops::{Conflict, Control, Job, Options};
use serde::Serialize;

/// Ficheros pequeños del juego de prueba y su tamaño.
const SMALL_FILES: usize = 400;
const SMALL_SIZE: usize = 4 * 1024;
/// Tamaño del fichero grande.
const BIG_SIZE: usize = 32 * 1024 * 1024;
/// Si una prueba de hilos tarda más, no se prueban más hilos.
const STEP_BUDGET: Duration = Duration::from_secs(12);
/// Hilos que deben ganar al menos esto para preferirse a menos hilos.
const WORTH: f64 = 1.1;
/// Lo que deben ganar dos copias a la vez frente a una para recomendarlas.
const PARALLEL_WORTH: f64 = 1.2;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SmallRun {
    pub threads: u32,
    pub files_per_s: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Measure {
    pub media: dux_extras::media::MediaInfo,
    pub small: Vec<SmallRun>,
    /// Hilos recomendados para ficheros pequeños: los menos que dan casi lo mejor.
    pub small_workers: u32,
    /// MB/s de una copia grande sola.
    pub big_mb_s: f64,
    /// MB/s sumados de dos copias grandes a la vez.
    pub parallel_mb_s: f64,
    /// Copias a la vez recomendadas en el mismo disco.
    pub same_device: u32,
    pub seconds: f64,
}

/// Carpeta que se borra al salir de ámbito, pase lo que pase.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unique(prefix: &str) -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{prefix}-{:x}-{nanos:x}", std::process::id())
}

/// Hilos que se prueban: potencias de dos hasta el doble de núcleos y 32 como mucho.
pub fn candidates(cpus: u32) -> Vec<u32> {
    let top = (cpus.max(1) * 2).min(32);
    let mut out = vec![1];
    while out.last().is_some_and(|&n| n * 2 <= top) {
        out.push(out.last().unwrap() * 2);
    }
    out
}

/// Los menos hilos cuyo ritmo queda a menos de un 10 % del mejor.
pub fn pick_threads(runs: &[SmallRun]) -> u32 {
    let best = runs.iter().map(|r| r.files_per_s).fold(0.0, f64::max);
    runs.iter().find(|r| r.files_per_s * WORTH >= best).map_or(1, |r| r.threads)
}

/// Dos a la vez si juntas rinden al menos un 20 % más que una sola.
pub fn pick_same_device(single_mb_s: f64, parallel_mb_s: f64) -> u32 {
    if single_mb_s > 0.0 && parallel_mb_s >= single_mb_s * PARALLEL_WORTH { 2 } else { 1 }
}

fn copy(sources: Vec<PathBuf>, dest: &Path, threads: usize) -> Result<Duration, String> {
    std::fs::create_dir_all(dest).map_err(|e| crate::attrs::code(&e))?;
    let started = Instant::now();
    let options = Options { sync: Some(true), small_threads: threads, ..Options::default() };
    let end = dux_ops::run_with(Job::Copy { sources, dest_dir: dest.to_path_buf(), conflict: Conflict::Overwrite }, options, &Control::default(), &mut |_| {});
    if let Some(e) = end.progress.errors.first() {
        return Err(e.code.clone());
    }
    Ok(started.elapsed())
}

fn mb_s(bytes: usize, time: Duration) -> f64 {
    bytes as f64 / 1_000_000.0 / time.as_secs_f64().max(1e-6)
}

/// Mide la carpeta `path` (debe existir y admitir escritura).
pub fn measure(path: &Path) -> Result<Measure, String> {
    if !path.is_dir() {
        return Err("not_a_directory".into());
    }
    let started = Instant::now();
    let media = dux_extras::media::detect(path);
    let source = Scratch(std::env::temp_dir().join(unique("duxbench-src")));
    let target = Scratch(path.join(format!(".{}", unique("duxbench"))));
    let small_dir = source.0.join("pequenos");
    std::fs::create_dir_all(&small_dir).map_err(|e| crate::attrs::code(&e))?;
    let block = vec![b'd'; SMALL_SIZE];
    for i in 0..SMALL_FILES {
        std::fs::write(small_dir.join(format!("{i:04}.dat")), &block).map_err(|e| crate::attrs::code(&e))?;
    }
    let big = source.0.join("grande.bin");
    std::fs::write(&big, (0..BIG_SIZE).map(|i| (i % 251) as u8).collect::<Vec<u8>>()).map_err(|e| crate::attrs::code(&e))?;
    std::fs::create_dir_all(&target.0).map_err(|e| crate::attrs::code(&e))?;

    let mut small = Vec::new();
    for threads in candidates(dux_extras::media::machine().cpus) {
        let dest = target.0.join(format!("h{threads}"));
        let time = copy(vec![small_dir.clone()], &dest, threads as usize)?;
        let _ = std::fs::remove_dir_all(&dest);
        small.push(SmallRun { threads, files_per_s: SMALL_FILES as f64 / time.as_secs_f64().max(1e-6) });
        if time > STEP_BUDGET {
            break;
        }
    }

    let single = copy(vec![big.clone()], &target.0.join("uno"), 1)?;
    let _ = std::fs::remove_dir_all(target.0.join("uno"));
    let both = Instant::now();
    let (a, b) = std::thread::scope(|scope| {
        let first = scope.spawn(|| copy(vec![big.clone()], &target.0.join("dos-a"), 1));
        let second = scope.spawn(|| copy(vec![big.clone()], &target.0.join("dos-b"), 1));
        (first.join().unwrap_or(Err("task_failed".into())), second.join().unwrap_or(Err("task_failed".into())))
    });
    a?;
    b?;
    let both = both.elapsed();
    let (big_mb_s, parallel_mb_s) = (mb_s(BIG_SIZE, single), mb_s(BIG_SIZE * 2, both));
    Ok(Measure {
        media,
        small_workers: pick_threads(&small),
        small,
        big_mb_s,
        parallel_mb_s,
        same_device: pick_same_device(big_mb_s, parallel_mb_s),
        seconds: started.elapsed().as_secs_f64(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn se_prueban_potencias_de_dos_hasta_el_doble_de_nucleos() {
        assert_eq!(candidates(1), vec![1, 2]);
        assert_eq!(candidates(6), vec![1, 2, 4, 8]);
        assert_eq!(candidates(64), vec![1, 2, 4, 8, 16, 32]);
    }

    #[test]
    fn se_eligen_los_menos_hilos_que_dan_casi_lo_mejor_y_dos_copias_solo_si_compensan() {
        let runs = |v: &[(u32, f64)]| v.iter().map(|&(threads, files_per_s)| SmallRun { threads, files_per_s }).collect::<Vec<_>>();
        assert_eq!(pick_threads(&runs(&[(1, 100.0), (2, 180.0), (4, 300.0), (8, 310.0)])), 4);
        assert_eq!(pick_threads(&runs(&[(1, 100.0), (2, 95.0)])), 1, "un disco que no gana con hilos");
        assert_eq!(pick_threads(&[]), 1);
        assert_eq!(pick_same_device(500.0, 900.0), 2);
        assert_eq!(pick_same_device(120.0, 125.0), 1);
        assert_eq!(pick_same_device(0.0, 0.0), 1);
    }

    #[test]
    fn medir_copia_de_verdad_y_no_deja_nada_en_la_carpeta() {
        let tmp = tempfile::tempdir().unwrap();
        let m = measure(tmp.path()).unwrap();
        assert!(!m.small.is_empty() && m.small[0].threads == 1);
        assert!(m.big_mb_s > 0.0 && m.parallel_mb_s > 0.0);
        assert!((1..=2).contains(&m.same_device));
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0, "se borra lo de la prueba");
        assert!(measure(&tmp.path().join("no-existe")).is_err());
    }

    /// Banco de medidas a mano: `DUX_BENCH_DIR=/ruta cargo test --lib bench::tests::banco -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn banco() {
        for dir in std::env::var("DUX_BENCH_DIR").unwrap_or_default().split(':').filter(|d| !d.is_empty()) {
            let m = measure(Path::new(dir)).unwrap();
            println!("{dir}: {m:?}");
        }
    }
}
