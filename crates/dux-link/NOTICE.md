# Avisos de terceros de `dux-link`

## rustyfiles (`rf-nearby`)

El protocolo de aplicación de DuxLink se inspira en la crate `rf-nearby` del proyecto
rustyfiles, y parte de su código se ha adaptado (reescrito sobre otro transporte, con otros
identificadores y con validaciones más estrictas). Licencia MIT.

Copyright (c) 2026 Özer Güzel (gelenmedya)

Ficheros de origen (`crates/rf-nearby/` de rustyfiles) y dónde se usa cada uno:

| Origen | Qué se tomó | Destino en `dux-link` |
|---|---|---|
| `src/proto.rs` | Tramas de 4 bytes de longitud + JSON, lectura que no reserva según lo anunciado, saludo/respuesta, idea de `safe_parts` | `src/proto.rs` |
| `src/transfer.rs` | Flujo oferta → respuesta → un flujo por fichero → resultado, reanudación por desplazamiento, BLAKE3 de lo ya recibido, nombres numerados ` (2)`, temporal y renombrado final, cancelación por código de cierre | `src/transfer.rs` |
| `src/tls.rs` | Código de emparejamiento de seis dígitos derivado del exportador TLS (RFC 5705) | `src/pairing.rs` |
| `src/lib.rs` | Forma de la API (servicio con su propio hilo de ejecución y un único oyente), límite de ofertas en espera y de conexiones sin saludo, visibilidad con caducidad | `src/service.rs` |
| `src/discovery.rs` | Anuncio y búsqueda con `mdns-sd`, actualización del anuncio sin darse de baja | `src/discovery.rs` |
| `src/identity.rs`, `src/trust.rs` | Identidad creada una vez; lista de equipos de confianza en JSON con temporal + renombrado | `src/identity.rs`, `src/trust.rs` |
| `tests/loopback.rs` | Forma de las pruebas de dos equipos en un proceso | `tests/common/mod.rs`, `tests/loopback.rs` |

Texto de la licencia MIT:

> Permission is hereby granted, free of charge, to any person obtaining a copy of this software
> and associated documentation files (the "Software"), to deal in the Software without
> restriction, including without limitation the rights to use, copy, modify, merge, publish,
> distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the
> Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or
> substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING
> BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
> NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
> DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## Dependencias directas

| Crate | Licencia |
|---|---|
| `iroh` 1.6 (y `iroh-relay` 1.6 solo en pruebas) | MIT OR Apache-2.0 |
| `mdns-sd` 0.22 | Apache-2.0 OR MIT |
| `rustls` 0.23 | Apache-2.0 OR ISC OR MIT |
| `blake3` 1 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception |
| `hmac` 0.12, `sha2` 0.10 | MIT OR Apache-2.0 |
| `tokio` 1 | MIT |
| `getrandom` 0.3, `serde`, `serde_json`, `unicode-normalization`, `libc` | MIT OR Apache-2.0 |
