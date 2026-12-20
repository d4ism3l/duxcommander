import { useEffect, useMemo, useState } from "react";
import { useT } from "../store/settings";

interface Library {
  kind: "rust" | "npm";
  name: string;
  version: string;
  license: string;
  url: string;
}

/** Bibliotecas de terceros que lleva la aplicación, con su licencia; se cargan al abrir la lista. */
export function ThirdParty() {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [libs, setLibs] = useState<Library[] | null>(null);
  const [query, setQuery] = useState("");

  useEffect(() => {
    if (!open || libs) return;
    import("../third-party.json").then((m) => setLibs(m.default as Library[])).catch(() => setLibs([]));
  }, [open, libs]);

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (libs ?? []).filter((l) => !q || l.name.toLowerCase().includes(q) || l.license.toLowerCase().includes(q));
  }, [libs, query]);

  return (
    <details className="third-party" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>{t("about.thirdParty")}</summary>
      <p className="muted">{t("about.thirdParty.files")}</p>
      {libs == null ? (
        <p className="muted">{t("status.loading")}</p>
      ) : (
        <>
          <input type="search" value={query} placeholder={t("about.thirdParty.filter")} aria-label={t("about.thirdParty.filter")} onChange={(e) => setQuery(e.target.value)} />
          <p className="muted">{t("about.thirdParty.count", { shown: shown.length, total: libs.length })}</p>
          <div className="third-party-list">
            <table>
              <tbody>
                {shown.map((l) => (
                  <tr key={`${l.kind}:${l.name}@${l.version}`}>
                    <td>{l.name}</td>
                    <td className="muted">{l.version}</td>
                    <td className="muted">{l.kind}</td>
                    <td>{l.license}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </details>
  );
}
