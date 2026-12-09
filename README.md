# DuxCommander

Gestor de ficheros de doble panel, orientado a teclado, en Rust + Tauri 2 + React.

## Estructura

- `crates/dux-core`: entradas, orden, categorías y validación de nombres.
- `crates/dux-vfs`: contrato `Vfs` y proveedor de disco local.
- `app/src-tauri`: aplicación Tauri (comandos `dux_*`, listados paginados, ajustes en `settings.toml`).
- `app/src`: interfaz React (paneles, comandos `dux.*`, paletas, ajustes).

## Desarrollo

```bash
cd app
pnpm install
pnpm tauri dev          # aplicación de escritorio
pnpm dev                # solo la interfaz en el navegador, con datos simulados
pnpm typecheck && pnpm test
cargo test --workspace  # desde la raíz
```

Medición de F0 (100.000 ficheros reales):

```bash
cargo test -p duxcommander --release -- --ignored --nocapture cien_mil
```
