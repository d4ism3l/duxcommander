import { hasMessage, type Translate } from "./i18n";

/** Texto para un código de error del backend (`not_found`, `invalid_name:name_separator`, `io:…`). */
export function errorText(t: Translate, code: unknown): string {
  const raw = String(code);
  const head = raw.split(":")[0];
  const key = `error.${head}`;
  return hasMessage(key) ? t(key, { detail: raw.slice(head.length + 1, head.length + 81) }) : t("error.unknown", { code: raw.slice(0, 80) });
}
