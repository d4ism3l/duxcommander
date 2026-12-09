# Avisos de terceros — dux-extras

Parte de esta crate adapta ideas y fragmentos de **rustyfiles**, publicado bajo licencia MIT.

```
MIT License

Copyright (c) 2026 Özer Güzel (gelenmedya)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Qué se adaptó y de dónde

| Fichero de dux-extras | Origen en rustyfiles (`crates/rf-core/src/`) | Alcance |
|---|---|---|
| `src/usage/treemap.rs` (`Rect`, `worst`, `squarify`) | `treemap.rs` | Fragmento sustancial: el algoritmo «squarified» y sus comprobaciones de prueba (cobertura, solape, proporción), pasado a `f64`, con pesos cero en cualquier posición y rectángulos no finitos. El reparto por niveles (`treemap`, celdas «otros», topes) es propio. |
| `src/organize/rule.rs` (`ext_of`, `stem_of`, limpieza de extensiones y de valores de plantilla) | `organize/rule.rs` | Funciones pequeñas copiadas casi literalmente; el modelo de condiciones/acciones sigue su diseño con otro conjunto de variantes. |
| `src/organize/safety.rs` (lista `IN_USE_EXTS`, detección de cerrojos `~$` y `.~lock.`) | `organize/safety.rs` (`PARTIAL_EXTS`, `is_partial_download`) | Lista de extensiones ampliada (`duxpart`, `lock`, `lck`); la idea de «sitios protegidos» rellenados desde el entorno, rehecha para Linux, macOS y Windows. |
| `src/organize/plan.rs` | `organize/plan.rs` | Solo el diseño: hechos recogidos aparte, plan puro, primera regla que se aplica decide, nunca sobrescribir. Código propio (aquí un destino ocupado es un conflicto marcado, no un nombre numerado). |
| `src/tags.rs` (`DEFAULT_TAGS`) | `tags.rs` | Los siete colores de partida y la idea de definiciones con id estable; el índice por carpeta y el mantenimiento son propios. |
| `src/shelf.rs` | `shelf.rs` | El diseño (lista ordenada sin duplicados, `relocate`, poda de rutas perdidas); código propio con persistencia. |

No se ha tomado nada de `crates/rf-win` (tamaños de carpeta por MFT) ni de `rf-app`: el
cálculo de uso de disco, los recientes y el estado de Git son implementaciones propias.
