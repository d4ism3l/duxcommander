import { useEffect, useRef, useState } from "react";
import { KeyRound, ShieldAlert } from "lucide-react";

import { safeName } from "../format";
import { api, type PromptAnswer, type PromptRequest } from "../ipc";
import { useT } from "../store/settings";
import { useDialog } from "./Chrome";

/**
 * Preguntas que hace una conexión mientras se abre: la clave de un servidor desconocido y las
 * credenciales. Las respuestas solo viajan al proceso de Rust; aquí no se guardan.
 */
export function ConnPromptDialog() {
  const t = useT();
  const [queue, setQueue] = useState<PromptRequest[]>([]);
  const [values, setValues] = useState<string[]>([]);
  const current = queue[0] ?? null;
  const answered = useRef(false);

  useEffect(() => {
    let off: (() => void) | undefined;
    let gone = false;
    api.onPrompt((p) => setQueue((q) => [...q, p])).then((f) => (gone ? f() : (off = f))).catch(() => undefined);
    return () => {
      gone = true;
      off?.();
    };
  }, []);

  useEffect(() => {
    answered.current = false;
    setValues(current ? (current.kind === "interactive" ? current.prompts.map(() => "") : [""]) : []);
  }, [current]);

  const reply = (answer: PromptAnswer) => {
    if (!current || answered.current) return;
    answered.current = true;
    api.promptAnswer(current.id, answer).catch(() => undefined);
    setValues([]);
    setQueue((q) => q.slice(1));
  };

  const dialog = useDialog(current != null, () => reply({ cancel: true }));
  const who = current ? `${current.user ? `${current.user}@` : ""}${current.host}${current.port && current.port !== 22 ? `:${current.port}` : ""}` : "";

  return (
    <dialog {...dialog} className="dialog prompt-dialog" aria-label={t("prompt.title")}>
      {current && (current.kind === "host_key" || current.kind === "tls_cert") && (
        <div className="prompt">
          <header className="settings-head">
            <ShieldAlert size={18} aria-hidden />
            <h3>{t(current.kind === "tls_cert" ? "prompt.tlsCert.title" : "prompt.hostKey.title")}</h3>
          </header>
          <p>{t(current.kind === "tls_cert" ? "prompt.tlsCert.text" : "prompt.hostKey.text", { host: safeName(who) })}</p>
          <dl className="prompt-key">
            {current.key_type && (
              <>
                <dt>{t("prompt.hostKey.type")}</dt>
                <dd>{safeName(current.key_type)}</dd>
              </>
            )}
            <dt>{t("prompt.hostKey.fingerprint")}</dt>
            <dd><code>{safeName(current.fingerprint)}</code></dd>
          </dl>
          <p className="muted">{t(current.kind === "tls_cert" ? "prompt.tlsCert.check" : "prompt.hostKey.check")}</p>
          <footer className="dialog-actions">
            <button type="button" className="btn" onClick={() => reply({ decision: "reject" })} autoFocus>{t("prompt.hostKey.reject")}</button>
            <span style={{ flex: 1 }} />
            <button type="button" className="btn" onClick={() => reply({ decision: "once" })}>{t("prompt.hostKey.once")}</button>
            <button type="button" className="btn primary" onClick={() => reply({ decision: "save" })}>{t("prompt.hostKey.save")}</button>
          </footer>
        </div>
      )}
      {current && current.kind !== "host_key" && current.kind !== "tls_cert" && (
        <form
          className="prompt"
          onSubmit={(e) => {
            e.preventDefault();
            reply({ secrets: values });
          }}
        >
          <header className="settings-head">
            <KeyRound size={18} aria-hidden />
            <h3>{t(`prompt.${current.kind}.title`)}</h3>
          </header>
          <p>
            {current.kind === "passphrase"
              ? t("prompt.passphrase.text", { key: safeName(current.key_path) })
              : t("prompt.password.text", { host: safeName(who) })}
          </p>
          {current.attempt > 1 && <p className="field-error" role="alert">{t("prompt.retry")}</p>}
          {current.kind === "interactive" && current.instructions && <p className="muted">{safeName(current.instructions)}</p>}
          {(current.kind === "interactive" ? current.prompts : [{ text: t(current.kind === "passphrase" ? "prompt.passphrase.label" : "prompt.password.label"), echo: false }]).map((p, i) => (
            <label key={i} className="field">
              <span>{safeName(p.text)}</span>
              <input
                type={p.echo ? "text" : "password"}
                autoComplete="off"
                spellCheck={false}
                maxLength={4096}
                value={values[i] ?? ""}
                autoFocus={i === 0}
                onChange={(e) => setValues((v) => v.map((x, j) => (j === i ? e.target.value : x)))}
              />
            </label>
          ))}
          <footer className="dialog-actions">
            <button type="button" className="btn" onClick={() => reply({ cancel: true })}>{t("common.cancel")}</button>
            <button type="submit" className="btn primary">{t("common.ok")}</button>
          </footer>
        </form>
      )}
    </dialog>
  );
}
