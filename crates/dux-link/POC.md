# Prueba de concepto del transporte de DuxLink (decisión D12)

Fecha: 2026-12-09 · Máquina: Linux 7.0.0-44, 16 núcleos · `rustc 1.98.1`, `cargo 1.98.1`

## Qué se evaluó

Alternativa **B**: `iroh` (conexión directa con travesía de NAT y, si no se puede, relay) más
`iroh-relay` autoalojado como pasarela. Alternativa **A** (respaldo): QUIC con `quinn` + `rustls`
como `rf-nearby`, solo red local.

Versiones, las últimas publicadas en crates.io el día de la prueba:

| Crate | Versión | Nota |
|---|---|---|
| `iroh` | 1.6.0 | `default-features = false, features = ["tls-ring"]` (sin `metrics`, sin `portmapper`) |
| `iroh-relay` | 1.6.0 | cliente dentro de `iroh`; servidor solo en pruebas (`features = ["server"]`) |
| `noq` / `noq-proto` | 1.7.0 | la implementación de QUIC de iroh 1.x (ya no usa `quinn`) |
| `rustls` | 0.23.48 | con `ring` |
| `mdns-sd` | 0.22.1 | descubrimiento propio, no el de iroh |

La API se leyó en el código fuente (`~/.cargo/registry/src/*/iroh-1.6.0` y vecinos), no de
memoria. Las rutas `fichero:línea` de abajo son de esas copias.

## Veredicto

| Criterio | Veredicto | Evidencia |
|---|---|---|
| 1. Código de emparejamiento de extremo a extremo | **CUMPLE** | exportador expuesto; 3 pruebas; se refuerza con compromiso (ver abajo) |
| 2. Sin servicios de terceros | **CUMPLE**, con una condición de configuración obligatoria | lectura de código + captura de red en un espacio de nombres sin salida |
| 3. Red local (mDNS + conexión directa sin relay) | **CUMPLE** | 2 pruebas con multidifusión real en esta máquina |

**Recomendación: B.** Es el transporte implementado en esta crate.

## Criterio 1: código de emparejamiento

- `iroh::endpoint::Connection::export_keying_material(&self, output, label, context)` existe
  (`iroh-1.6.0/src/endpoint/connection.rs:1115`) y delega en `noq` → `rustls`
  (`noq-proto-1.7.0/src/crypto/rustls.rs:208`): es el exportador de RFC 5705 de la sesión TLS 1.3.
- La sesión TLS es entre los dos equipos, no con el relay: cada lado presenta su clave pública
  Ed25519 como certificado y la verificación del cliente está configurada en el servidor
  (`iroh-1.6.0/src/tls.rs:116`), así que los dos extremos conocen la identidad demostrada del
  otro (`Connection::remote_id`, `connection.rs:1167`). El relay reenvía datagramas QUIC ya cifrados.
- Pruebas (`tests/poc_iroh.rs`):
  - `el_exportador_coincide_en_los_dos_extremos_y_cambia_en_cada_sesion`
  - `un_intermediario_que_termina_dos_sesiones_obtiene_valores_distintos` (A↔M y M↔B dan valores
    distintos, y además A y B ven la identidad de M, no la del otro)
  - `un_extremo_que_marca_otra_identidad_no_conecta`
  - `por_un_relay_propio_la_ruta_es_relay_y_el_exportador_sigue_coincidiendo` (relay real en la
    prueba, endpoints sin sockets IP, todas las rutas `is_relay()`)

### Hallazgo: el exportador solo no basta con un código de seis dígitos

Esto es un análisis, **no verificado con un ataque implementado**. Un intermediario que puede
hacer que los dos usuarios marquen SU identidad (anuncio mDNS con el mismo nombre visible, o una
invitación falsificada) participa legítimamente en los dos saludos TLS. En el saludo en el que
hace de servidor puede elegir libremente su aleatorio y repetir el cálculo local del exportador
hasta que los seis dígitos coincidan con los de la otra sesión: son 10⁶ posibilidades, cuestión
de segundos, sin interacción con nadie. El esquema de `rf-nearby` (código = exportador mod 10⁶)
tiene esa debilidad; no es un problema de iroh.

Lo implementado (`src/pairing.rs`) añade un compromiso: quien inicia manda en su saludo
`BLAKE3(su id ‖ Nᵢ)`, quien responde manda su aleatorio `Nᵣ`, y solo entonces el primero revela
`Nᵢ`. El código es `BLAKE3_con_clave(exportador(«duxlink pairing», idᵢ ‖ idᵣ), idᵢ ‖ idᵣ ‖ Nᵢ ‖ Nᵣ) mod 10⁶`.
Cuando el intermediario conoce todo lo que fija un código ya no puede cambiar nada del otro:
acierta 1 vez entre 10⁶ por intento, y cada intento necesita a los dos usuarios mirando la
pantalla. El exportador sigue siendo lo que liga el código a la sesión.

## Criterio 2: sin servicios de terceros

Configuración elegida (`src/service.rs`, `DuxLink::start`):

```rust
Endpoint::builder(presets::Minimal)            // nunca presets::N0
    .relay_mode(RelayMode::Disabled | RelayMode::Custom(nuestras pasarelas))
    .clear_address_lookup()                    // sin DNS/pkarr de n0
    .dns_resolver(DnsResolver::builder().with_system_defaults().disable_fallback().build())
    .ca_tls_config(...)                        // raíces públicas incluidas o huella fijada
```

Lectura de código:

- `Builder::empty()` (`endpoint.rs:194`) arranca sin búsqueda de direcciones y con el relay
  desactivado; todo lo de n0 lo añade el preajuste `N0` (`endpoint/presets.rs:116`): `PkarrPublisher`,
  `PkarrResolver`, `DnsAddressLookup` contra `dns.iroh.link` y los relays `*.relay.n0.iroh.link`
  (`defaults.rs:27-33`). No usarlo es suficiente para n0.
- **Condición obligatoria:** el resolutor DNS por defecto de iroh lleva resolutores públicos de
  reserva (Cloudflare 1.1.1.1, Google 8.8.8.8, Quad9 9.9.9.9; `n0-dns-resolver-0.1.2/src/public_resolvers.rs:156-164`)
  en modo `Deferred` (`iroh-dns-1.6.0/src/dns.rs:251`): se consultan si falla el DNS del sistema.
  Solo se usa para resolver el nombre de la pasarela, pero es un tercero. Se desactiva con
  `disable_fallback()` (`dns.rs:494`). En la captura de abajo el resolutor por defecto no llegó a
  usar la reserva en 12 s, así que ese camino queda **razonado sobre el código, no observado**;
  se desactiva de todos modos.
- Las sondas de red (`net_report`: HTTPS y portal cautivo) solo van a los relays del mapa
  configurado (`net_report/reportgen.rs:574-590`), es decir, a nuestra pasarela. Con
  `NetReportConfig::minimal()` un endpoint sin sockets IP no llega a elegir pasarela (se observó
  en la prueba), por eso se deja la configuración por defecto.
- `portmapper` (UPnP/NAT-PMP contra el router local) y `metrics` quedan fuera al no activar sus
  características.

Prueba de configuración efectiva: `la_configuracion_elegida_no_contiene_servicios_de_terceros`
(`tests/poc_iroh.rs`): sin búsqueda de direcciones, sin URL de relay en la dirección del
endpoint, mapa de relays vacío, y con pasarela propia solo figura la nuestra.

Prueba empírica (`scripts/poc-sinkhole.sh` + `tests/poc_sinkhole.rs`): cada caso corre en un
espacio de nombres de red propio y sin salida (`unshare -rn`, disponible sin privilegios en esta
máquina) donde toda dirección IPv4/IPv6 es local (`ip route add local default dev lo`), con
`tcpdump` registrando cada paquete. Salida literal:

```
== sin_relays
   conexión directa establecida entre e391a8024e y fc84848775
   test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 12.04s
   paquetes capturados: 19
   nombres DNS consultados:
   destinos fuera del bucle local (IP.puerto):
== con_pasarela_propia
   conexión directa establecida entre f7261d8ab2 y 387829f1b4
   test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 12.04s
   paquetes capturados: 947
   nombres DNS consultados:
          190 A? gw.duxlink.test.
          190 AAAA? gw.duxlink.test.
   destinos fuera del bucle local (IP.puerto):
== servicio_dux_link
   servicio dux-link en marcha: 47c1051448333feee0692d372dc7dd5541b1381c79fd4a61b4ed48a8fc10ba3d (mDNS: None)
   test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 12.01s
   paquetes capturados: 484
   nombres DNS consultados:
           94 A? gw.duxlink.test.
           94 AAAA? gw.duxlink.test.
   destinos fuera del bucle local (IP.puerto):
            4 > 224.0.0.22:
           10 > 224.0.0.251.5353:
            4 > ff02::16:
           10 > ff02::fb.5353:
== control_resolutor_por_defecto
   test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 12.01s
   paquetes capturados: 468
   nombres DNS consultados:
           96 A? gw.duxlink.test.
           96 AAAA? gw.duxlink.test.
   destinos fuera del bucle local (IP.puerto):
== control_preajuste_n0
   test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 12.01s
   paquetes capturados: 1020
   nombres DNS consultados:
           38 A? aps1-1.relay.n0.iroh.link.
           66 A? dns.iroh.link.
           33 A? euc1-1.relay.n0.iroh.link.
           33 A? use1-1.relay.n0.iroh.link.
           42 A? usw1-1.relay.n0.iroh.link.
           38 AAAA? aps1-1.relay.n0.iroh.link.
           66 AAAA? dns.iroh.link.
           33 AAAA? euc1-1.relay.n0.iroh.link.
           33 AAAA? use1-1.relay.n0.iroh.link.
           42 AAAA? usw1-1.relay.n0.iroh.link.
   destinos fuera del bucle local (IP.puerto):
capturas en <directorio temporal>
```

Lectura: sin pasarela no sale ni una consulta DNS ni un paquete fuera del bucle local (los 19
paquetes son la conexión directa entre los dos endpoints). Con pasarela propia solo se pregunta
por su nombre. El servicio real de esta crate (`servicio_dux_link`: todas las interfaces, mDNS
activo, visible para todos) añade únicamente multidifusión local: mDNS (`224.0.0.251:5353`,
`ff02::fb`) y la suscripción a esos grupos (IGMP `224.0.0.22`, MLD `ff02::16`). El control con
`presets::N0` demuestra que la captura sí ve lo que se intenta: aparecen `dns.iroh.link` y los
cuatro relays de n0.

Límite de esta prueba: en el sumidero nadie contesta al DNS, así que no se observa lo que el
endpoint hace DESPUÉS de resolver la pasarela. Eso lo cubren las pruebas con un `iroh-relay`
real en bucle local (`tests/gateway.rs`), que no capturan tráfico.

## Criterio 3: red local

- Se usa `mdns-sd` propio (como `rf-nearby`) con el servicio `_duxlink._udp`, no la crate de
  descubrimiento de iroh: hace falta controlar qué se anuncia según la visibilidad. Las
  direcciones descubiertas se pasan al endpoint en el `EndpointAddr` de la conexión.
- `mdns_entrega_las_direcciones_y_la_conexion_es_directa` (`tests/poc_iroh.rs`): dos demonios
  mDNS, relay desactivado, todas las rutas `is_ip()`.
- `dos_equipos_se_descubren_por_mdns_se_emparejan_y_envian_en_directo` (`tests/lan.rs`): lo
  mismo por la API de la crate, incluidos el anuncio opaco de «solo emparejados» y la retirada
  del anuncio al apagar la visibilidad. Ruta notificada: `Direct`.

Las dos corren con multidifusión real en las interfaces de esta máquina, las dos instancias en
el mismo equipo. No se ha probado entre dos equipos físicos.

## Salida de las pruebas

`cargo test -p dux-link` (resumen literal):

```
     Running unittests src/lib.rs (target/debug/deps/dux_link-229e8304076cd559)
test result: ok. 39 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.12s
     Running tests/gateway.rs (target/debug/deps/gateway-06e006598475ee6d)
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.36s
     Running tests/lan.rs (target/debug/deps/lan-8c0a14c6a08e30f2)
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.25s
     Running tests/loopback.rs (target/debug/deps/loopback-e785d2f024b0f140)
test result: ok. 25 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.18s
     Running tests/poc_iroh.rs (target/debug/deps/poc_iroh-ea56412d41a9dd77)
test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.06s
     Running tests/poc_sinkhole.rs (target/debug/deps/poc_sinkhole-45a52de9aff877a0)
test result: ok. 0 passed; 0 failed; 5 ignored; 0 measured; 0 filtered out; finished in 0.00s
   Doc-tests dux_link
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
```

Las 5 ignoradas son los casos del sumidero, que solo tienen sentido dentro del guion.

## Peso

| Medida | Valor |
|---|---|
| Crates de `dux-link` (`cargo tree -p dux-link -e normal,build`, únicas, Linux) | 246 |
| De ellas, nuevas respecto al resto del workspace | 86 |
| `cargo tree -p dux-link -e normal \| wc -l` | 679 líneas |
| `cargo tree --workspace \| wc -l` antes → después | 1651 → 2323 líneas (*) |
| Crates únicas del workspace antes → después | 492 → 629 (*) |
| Paquetes en `Cargo.lock` antes → después | 670 → 820 (*) |
| Compilación en frío de `cargo build -p dux-link` (perfil dev, 16 núcleos) | 47 s de reloj, 203 s de CPU |
| Primera compilación en frío de las pruebas de concepto (`iroh` con `test-utils`: servidor de relay, `reqwest`, `axum`) | 37 s de reloj, 231 s de CPU |
| Tamaño del directorio `target` solo con `dux-link` (dev) | 1,6 GB |

(*) El workspace lo editaban otras tareas a la vez durante la medida: esas tres cifras incluyen
dependencias ajenas. Las dos primeras filas son las fiables para lo que añade DuxLink.

Las más pesadas de las nuevas: `iroh`, `iroh-relay`, `noq-proto`, `hyper`/`h2`/`reqwest` (cliente
HTTP del relay), `netwatch`/`netlink-*` (cambios de red), `tokio-websockets`.

`cargo check -p duxcommander` sigue pasando: la aplicación todavía no depende de `dux-link`, y
añadir la crate no cambió la resolución del resto.

## Licencias

Nada GPL. Del cierre de dependencias de `dux-link`: todo MIT, Apache-2.0, BSD, ISC, Zlib o
Unlicense, salvo:

- `Unicode-3.0` (18 crates `icu_*`/`zerovec`… que llegan por `url`/`idna`, más `unicode-normalization`): permisiva.
- `CDLA-Permissive-2.0` (`webpki-roots`, `webpki-root-certs`: la lista de raíces de Mozilla): permisiva, de datos.
- `r-efi` ofrece `MIT OR Apache-2.0 OR LGPL-2.1-or-later`: se toma MIT; además solo compila para destinos UEFI.

`Unicode-3.0` y `CDLA-Permissive-2.0` no están en la lista literal de `CONVENCIONES.md`
(MIT/Apache-2.0/BSD/ISC): son permisivas, pero conviene que alguien lo dé por bueno.

## Riesgos de B

1. **API inestable.** iroh cambió de QUIC (`quinn` → `noq`) y de nombres (`NodeId` → `EndpointId`,
   `discovery` → `address_lookup`) entre versiones. Fijar `iroh = "1.6"` y tratar cada subida como
   una tarea con estas pruebas delante. Exige Rust ≥ 1.91.
2. **Los valores por defecto de iroh van a n0.** Un `presets::N0` o un resolutor DNS por defecto
   en un cambio futuro reintroduce terceros en silencio. La defensa es el guion del sumidero, que
   es manual (necesita `unshare` y `tcpdump`): no corre con `cargo test`.
3. **Peso**: 86 crates y ~47 s de compilación en frío para un módulo opcional. Propuesta: que la
   aplicación dependa de `dux-link` tras una característica de Cargo (`duxlink`), apagada en las
   compilaciones de desarrollo que no la toquen.
4. **Sin verificar**: Windows y macOS (no se ha compilado ni ejecutado ahí), travesía de NAT
   entre redes reales, una pasarela en Internet con certificado de una autoridad pública, dos
   equipos físicos en una LAN, redes que bloquean UDP.
5. **La pasarela ve metadatos**: quién habla con quién (claves públicas), direcciones IP,
   volumen y horario. No ve contenido ni nombres de fichero.
6. **0-RTT**: la configuración TLS interna de iroh lo deja habilitado (`tls.rs:89`). DuxLink no lo
   usa (nunca llama a `into_0rtt`), pero es superficie que no controlamos.
7. **Operar la pasarela**: hay que desplegar y mantener un `iroh-relay` (binario aparte, TLS,
   opcionalmente credencial de acceso). Esta crate solo trae el cliente.

## Qué haría falta para A (si se descartara B)

Sustituir `service.rs`/`transfer.rs` sobre `quinn::Endpoint` con certificados autofirmados y
verificador propio (como `rf-nearby/src/tls.rs`), derivar el id del certificado, y renunciar a
pasarela, invitaciones a distancia y ruta directa/relay hasta escribir un relay propio.
`proto`, `pairing`, `trust`, `identity`, `discovery` e `invite` no dependen de iroh salvo por el
tipo de la conexión y la clave Ed25519.
