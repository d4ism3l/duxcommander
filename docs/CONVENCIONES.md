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

## Contrato `Vfs` (crates/dux-vfs/src/lib.rs)
Todo proveedor de ficheros (local, SFTP, FTP, comprimido) implementa `dux_vfs::Vfs`: síncrono, sin seguir enlaces,
con `Capabilities`. Un fallo al listar es un error, nunca una lista vacía (un espejo podría borrar datos).
Los errores de red van en `VfsError::Network(codigo)`. `LocalVfs` es la implementación de referencia.

## Integración en la aplicación (solo para quien integre una función)
- Backend Tauri en `app/src-tauri/src/`: un módulo nuevo por función (`tools.rs`, `ssh.rs`...). Los comandos se llaman
  `dux_<funcion>_<accion>`, devuelven `Result<T, String>` con el código de error, corren el trabajo bloqueante con el
  ayudante `blocking(...)` de `lib.rs` y mandan progreso por `tauri::ipc::Channel` (ver `ops.rs` y `search.rs` como modelo,
  incluidas sus pruebas con `Channel::new`). NO edites `lib.rs`: entrega en tu informe las líneas exactas que hay que
  añadir (`mod`, `.manage(...)`, y los nombres para `generate_handler!`).
- Las entradas del panel se identifican por (id de listado, índice): usa `Listings` y `listing::child_path` de
  `app/src-tauri/src/listing.rs`; nunca aceptes del webview una ruta para operar si puedes evitarlo.
- Frontend en `app/src/features/<funcion>/`: `commands.ts` (exporta `commands: Command[]`; un comando con el mismo `id`
  que uno anunciado en `app/src/commands.ts` lo sustituye), `i18n.ts` (exporta `es` y `en`; claves `cmd.<id>` para los
  títulos de comando, `<funcion>.…` para lo demás, `error.<codigo>` para errores nuevos) e `index.tsx` (exporta `Root`,
  que monta los diálogos). Estado propio con `zustand` en un `store.ts` de esa carpeta. Llama al backend con `invoke` y
  `Channel` de `@tauri-apps/api/core` desde un `api.ts` propio, con una rama simulada cuando no hay Tauri
  (`isTauri` de `app/src/ipc.ts`) para poder ver la interfaz en el navegador.
- Reutiliza: `useDialog` (de `components/Chrome.tsx`), `useT`/`currentT`, `errorText`, `toast`, `formatSize`/`formatDate`,
  `targetsOf` (de `store/ops.ts`, da las entradas marcadas o la del cursor), `activeTab`/`other`/`refresh` (de `store/panels.ts`),
  las clases CSS existentes (`dialog`, `field`, `btn`, `btn primary`, `dialog-actions`, `muted`, `field-error`, `bar`,
  `search-*`) y las variables `--dux-*`. CSS propio en un `styles.css` de tu carpeta importado desde `index.tsx`. Sin
  estilos en línea salvo valores dinámicos por la propiedad `style` de React (la CSP prohíbe `style` en HTML y scripts en línea).
- Accesible con teclado, textos en español e inglés, sin `any`. `pnpm typecheck` (en `app/`) debe pasar.
- No edites ficheros compartidos (`lib.rs`, `commands.ts`, `i18n.ts`, `App.tsx`, `ipc.ts`, `styles.css`, `Cargo.toml` de la raíz).
  El `Cargo.toml` de `app/src-tauri` sí puedes tocarlo SOLO para añadir tu dependencia (una línea).
