# Seguridad

## Cómo avisar de un fallo

No abras una incidencia pública. Usa el aviso privado de GitHub:
pestaña **Security** del repositorio, **Report a vulnerability**. Solo lo ven los
mantenedores.

Incluye, si puedes:

- versión de DuxCommander (Ajustes › Acerca de) y sistema operativo;
- pasos o fichero que lo reproducen (un comprimido o una imagen, por ejemplo);
- qué consigue quien lo aproveche.

Respondemos en un plazo de 7 días y acordamos contigo cuándo publicarlo una vez
corregido.

## Versiones con correcciones

Solo la última versión publicada recibe correcciones de seguridad.

## Qué se considera fallo de seguridad

- Leer, escribir o borrar ficheros fuera de lo que el usuario eligió (comprimidos,
  copias, sincronización, DuxLink, FTP o SFTP).
- Ejecutar código al abrir, ver o listar un fichero.
- Salir del proceso aislado que lee comprimidos e imágenes (`dux-sandbox`).
- Saltarse el emparejamiento o el cifrado de DuxLink.
- Filtrar contraseñas, claves o el contenido de ficheros.

## Cómo está protegido

- Los comprimidos, las imágenes y el Markdown se leen en un proceso aparte. En Linux
  ese proceso queda encerrado con landlock y seccomp: solo lee lo que se le pide,
  solo escribe en el destino, no tiene red y no puede ejecutar programas.
- Cada cambio pasa pruebas, clippy, `cargo-deny`, `cargo-audit` y `pnpm audit`
  (`.github/workflows/ci.yml`). Cada semana se hace fuzzing de los lectores de
  comprimidos y se pasa Miri sobre los decodificadores de RAR
  (`.github/workflows/semanal.yml`).
