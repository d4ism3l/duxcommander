/** Textos de la función «term». Claves con el prefijo `term.` (o `cmd.dux.term.…` y `error.…` propios). */
export const es: Record<string, string> = {
  "cmd.dux.term.toggle": "Ir a la terminal / volver a los ficheros",
  "cmd.dux.term.close": "Cerrar terminal",
  "term.local": "Terminal local",
  "term.ssh": "Terminal SSH",
  "term.ended": "Proceso terminado · pulsa una tecla para cerrar",
  "term.exitCode": "Salió con código {code}",
  "error.terminal_failed": "No se pudo abrir la terminal.",
  "error.terminal_ftp_unsupported": "Una conexión FTP no tiene terminal; solo SFTP (SSH).",
  "error.terminal_archive": "No se puede abrir una terminal dentro de un comprimido.",
  "error.too_many_terminals": "Hay demasiadas terminales abiertas (máximo 16).",
  "error.terminal_gone": "La terminal ya no existe.",
  "error.terminal_closed": "La terminal está cerrada.",
};

export const en: Record<string, string> = {
  "cmd.dux.term.toggle": "Go to terminal / back to files",
  "cmd.dux.term.close": "Close terminal",
  "term.local": "Local terminal",
  "term.ssh": "SSH terminal",
  "term.ended": "Process ended · press any key to close",
  "term.exitCode": "Exited with code {code}",
  "error.terminal_failed": "Could not open the terminal.",
  "error.terminal_ftp_unsupported": "An FTP connection has no terminal; only SFTP (SSH).",
  "error.terminal_archive": "A terminal cannot be opened inside an archive.",
  "error.too_many_terminals": "Too many terminals are open (maximum 16).",
  "error.terminal_gone": "The terminal no longer exists.",
  "error.terminal_closed": "The terminal is closed.",
};
