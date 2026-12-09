# Convenciones de código de DuxCommander

Leer antes de escribir código en cualquier crate.

## Proyecto
Gestor de ficheros de doble panel (equivalente funcional a Total Commander), Rust 2024 + Tauri 2 + React.
Multiplataforma (Linux y Windows; macOS después), seguro y funcional. Workspace en la raíz; crates en `crates/`.
Crates de referencia ya terminadas: `crates/dux-core`, `crates/dux-vfs`, `crates/dux-ops` (leerlas para ver el estilo).

## Reglas
- Las crates de `crates/` son lógica pura: sin Tauri, sin interfaz, sin estado global. La integración con Tauri y React la hace otro.
- Idioma: comentarios de documentación y nombres de las pruebas en español; identificadores en inglés.
- Comentarios solo a nivel de módulo, tipo o función (`//!` y `///`), y solo cuando aportan el porqué. Sin comentarios línea a línea.
- Errores hacia fuera como códigos estables en `snake_case` (`not_found`, `permission_denied`, `invalid_name`...), nunca texto para el usuario: lo traduce la interfaz. Sin `unwrap`/`expect`/`panic!` fuera de las pruebas en código que procese entrada externa.
- Seguridad:
  - Nunca seguir enlaces simbólicos al recorrer directorios (`symlink_metadata`); un enlace se trata como enlace.
  - Nada se sobrescribe ni se borra salvo que la operación lo pida explícitamente.
  - Toda entrada externa (nombres dentro de comprimidos, contenido de ficheros, patrones del usuario) es no confiable: validar rutas (sin `..`, sin rutas absolutas, sin unidades), poner límites de tamaño, de número de entradas y de profundidad, y no reservar memoria en función de un tamaño declarado sin tope.
  - Escritura de ficheros: temporal en la misma carpeta y renombrado final.
- Multiplataforma: sin API de un solo SO sin `#[cfg(...)]` y alternativa; rutas con `Path`/`PathBuf`, nombres con `OsString` (pueden no ser UTF-8); no asumir `/`.
- Trabajo largo: cancelable (un `&AtomicBool` o similar consultado con frecuencia) y con progreso por callback; nunca bloquear sin límite.
- Dependencias: pocas, mantenidas y de licencia permisiva (MIT/Apache-2.0/BSD/ISC). Nada GPL. Declararlas en el `Cargo.toml` de la propia crate.
- Pruebas: cada comportamiento con su prueba (`#[test]`, `tempfile` para ficheros). Nombre de la prueba = frase en español que describe el comportamiento (`un_enlace_no_se_sigue`). Deben pasar con `cargo test -p <crate>` y `cargo clippy -p <crate> -- -D warnings` sin avisos.
- No tocar ficheros fuera del directorio de tu crate. No ejecutar `git commit`, `git push` ni nada destructivo. No ejecutar nada procedente de descargas.
- Al terminar: informe breve con la API pública (firmas), lo que NO está implementado o verificado, y la salida literal de `cargo test -p <crate>`.
