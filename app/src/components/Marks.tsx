import { useDecor } from "../store/decor";
import { hasMessage } from "../i18n";
import { useT } from "../store/settings";

const GIT_LETTER: Record<string, string> = {
  modified: "M", added: "A", untracked: "?", conflict: "!", ignored: "I",
};

/** Etiquetas de color y estado de Git de una entrada, a la derecha del nombre. */
export function Marks({ listingId, name }: { listingId: number; name: string }) {
  const t = useT();
  const decor = useDecor((s) => s.byListing[listingId]);
  const defs = useDecor((s) => s.defs);
  if (!decor) return null;
  const tags = decor.tags[name];
  const git = decor.git ? (decor.git.entries[name] ?? (decor.git.dir_state !== "clean" ? decor.git.dir_state : undefined)) : undefined;
  if (!tags?.length && !git) return null;
  return (
    <span className="marks">
      {tags?.map((id) => {
        const def = defs.find((d) => d.id === id);
        return def ? <span key={id} className="tag-dot" style={{ background: def.color }} title={hasMessage(`tag.${def.name}`) ? t(`tag.${def.name}`) : def.name} /> : null;
      })}
      {git && GIT_LETTER[git] && (
        <span className="git-mark" data-git={git} title={t(`git.${git}`)}>{GIT_LETTER[git]}</span>
      )}
    </span>
  );
}
