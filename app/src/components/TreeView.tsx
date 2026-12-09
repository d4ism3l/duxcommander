import { useCallback, useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, Folder, FolderOpen, Link2 } from "lucide-react";

import { api, type TreeNode } from "../ipc";
import { pathCrumbs, safeName } from "../format";
import { goTo, setActiveSide, type Side } from "../store/panels";
import { useSettings, useT } from "../store/settings";

type Children = TreeNode[] | "loading" | "error";

interface Props {
  side: Side;
  path: string;
}

/** Árbol de carpetas junto al panel: se despliega bajo demanda y sigue a la carpeta actual. */
export function TreeView({ side, path }: Props) {
  const t = useT();
  const showHidden = useSettings((s) => s.settings.panels.show_hidden);
  const [children, setChildren] = useState<Map<string, Children>>(new Map());
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const currentRef = useRef<HTMLButtonElement>(null);
  const crumbs = pathCrumbs(path);
  const root = crumbs[0];

  const childrenRef = useRef(children);
  childrenRef.current = children;

  const load = useCallback(
    (dir: string, force = false) => {
      const known = childrenRef.current.get(dir);
      if (!force && known !== undefined && known !== "error") return;
      if (known === undefined) setChildren((m) => new Map(m).set(dir, "loading"));
      api
        .treeChildren(dir, showHidden)
        .then((nodes) => setChildren((m) => new Map(m).set(dir, nodes)))
        .catch(() => setChildren((m) => new Map(m).set(dir, "error")));
    },
    [showHidden],
  );

  useEffect(() => {
    childrenRef.current = new Map();
    setChildren(new Map());
  }, [showHidden]);

  useEffect(() => {
    const chain = pathCrumbs(path).map((c) => c.path);
    setExpanded((prev) => {
      const next = new Set(prev);
      for (const p of chain) next.add(p);
      return next;
    });
    chain.forEach((p, i) => load(p, i === chain.length - 1));
  }, [path, load]);

  useEffect(() => {
    currentRef.current?.scrollIntoView({ block: "nearest" });
  }, [path, children]);

  const toggle = (dir: string) => {
    const opening = !expanded.has(dir);
    setExpanded((prev) => {
      const next = new Set(prev);
      if (opening) next.add(dir);
      else next.delete(dir);
      return next;
    });
    if (opening) load(dir);
  };

  if (!root) return null;

  const rows: React.ReactNode[] = [];
  const walk = (node: TreeNode, depth: number) => {
    const open = expanded.has(node.path);
    const isCurrent = node.path === path;
    rows.push(
      <div key={node.path} className="tree-row" style={{ paddingLeft: 4 + depth * 14 }} data-current={isCurrent || undefined} data-hidden={node.hidden || undefined}>
        <button
          className="tree-toggle"
          tabIndex={-1}
          aria-label={open ? t("tree.collapse") : t("tree.expand")}
          style={{ visibility: node.has_children ? "visible" : "hidden" }}
          onClick={() => toggle(node.path)}
        >
          {open ? <ChevronDown size={12} aria-hidden /> : <ChevronRight size={12} aria-hidden />}
        </button>
        <button
          ref={isCurrent ? currentRef : undefined}
          className="tree-label"
          tabIndex={-1}
          title={safeName(node.path)}
          onClick={() => {
            setActiveSide(side);
            void goTo(side, node.path);
          }}
          onDoubleClick={() => node.has_children && toggle(node.path)}
        >
          {node.link ? <Link2 size={14} aria-hidden /> : open ? <FolderOpen size={14} aria-hidden /> : <Folder size={14} aria-hidden />}
          <span>{safeName(node.name)}</span>
        </button>
      </div>,
    );
    if (!open) return;
    const list = children.get(node.path);
    if (list === "loading") rows.push(<div key={`${node.path}::l`} className="tree-row muted" style={{ paddingLeft: 22 + (depth + 1) * 14 }}>…</div>);
    else if (list === "error") rows.push(<div key={`${node.path}::e`} className="tree-row muted" style={{ paddingLeft: 22 + (depth + 1) * 14 }}>{t("tree.error")}</div>);
    else list?.forEach((child) => walk(child, depth + 1));
  };
  walk({ name: root.label, path: root.path, has_children: true, hidden: false, link: false }, 0);

  return (
    <nav className="tree-view" aria-label={t("tree.title")} onMouseDown={() => setActiveSide(side)}>
      {rows}
    </nav>
  );
}
