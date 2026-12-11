import { useEffect, useRef } from "react";

import { type Side, type Tab } from "../../store/panels";
import { attachTerminal, detachTerminal, focusInTerminal, focusTerminal } from "./sessions";

/** Cuerpo de una pestaña de terminal: engancha la sesión viva de la pestaña y la ajusta al hueco. */
export function TermPane({ tab, focused }: { side: Side; tab: Tab; focused: boolean }) {
  const host = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = host.current!;
    const session = attachTerminal(tab.key, tab.path, tab.term?.cwd ?? null, el);
    const sizes = new ResizeObserver(() => session.fit());
    sizes.observe(el);
    return () => {
      sizes.disconnect();
      detachTerminal(tab.key, el);
    };
  }, [tab.key, tab.path]);

  useEffect(() => {
    if (focused) focusTerminal(tab.key);
    else if (focusInTerminal() && host.current?.contains(document.activeElement)) (document.activeElement as HTMLElement).blur();
  }, [focused, tab.key]);

  return <div ref={host} className="term-pane" />;
}
