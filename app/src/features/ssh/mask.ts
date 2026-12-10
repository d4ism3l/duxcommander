const TAIL = 8;

/** Solo el final de una huella o clave (`SHA256:…r4UvCOqU`): basta para reconocerla sin mostrarla entera. */
export function tail(value: string): string {
  if (!value) return "";
  const cut = value.indexOf(":");
  const head = cut > 0 && cut < 10 ? value.slice(0, cut + 1) : "";
  const body = value.slice(head.length);
  return body.length <= TAIL ? value : `${head}…${body.slice(-TAIL)}`;
}
