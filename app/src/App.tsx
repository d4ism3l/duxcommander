import { ColumnSetsDialog } from "./components/Columns";
import { Fragment, useEffect, useMemo } from "react";

import { buildKeymap, runCommand } from "./commands";
import { CommandLine, CommandPalette, ContextMenu, FnBar, MenuBar, PromptDialog, Toasts, Toolbar } from "./components/Chrome";
import { FavoritesDialog } from "./components/Favorites";
import { JobsPanel, OpDialog } from "./components/Ops";
import { PackDialog } from "./components/Pack";
import { AttrsDialog } from "./components/Attrs";
import { PropsDialog } from "./components/Props";
import { OpenWithDialog } from "./components/OpenWith";
import { PlacesDialog } from "./components/Places";
import { DiskUsageDialog } from "./components/DiskUsage";
import { OrganizeDialog } from "./components/Organize";
import { ConnPromptDialog } from "./components/Prompt";
import { RemoteDialog } from "./components/Remote";
import { Panel } from "./components/Panel";
import { SearchDialog } from "./components/Search";
import { SettingsDialog } from "./components/SettingsDialog";
import { ViewerDialog } from "./components/Viewer";
import { SideBar } from "./components/SideBar";
import { sideCount, sideVisible, useSidebar } from "./store/sidebar";
import { FeatureRoots, QueueDock, QueuePanel } from "./features";
import { useQueue } from "./features/queue/store";
import { TERM_PASS } from "./features/term/sessions";
import { comboFromEvent } from "./format";
import { clearQuick, quickBackspace, quickSearch, refreshAll, usePanels } from "./store/panels";
import { useSettings } from "./store/settings";
import { modalOpen, useUi } from "./store/ui";
import { initDnd } from "./store/dnd";

/** Atajos de edición de texto que en un campo o en la consola son del campo, no de la aplicación. */
const TEXT_EDIT_KEYS = new Set(["Ctrl+A", "Ctrl+C", "Ctrl+V", "Ctrl+X", "Ctrl+Z", "Ctrl+Y", "Shift+Insert"]);

function isEditable(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  return !!el && (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT" || el.isContentEditable);
}

export function App() {
  const settings = useSettings((s) => s.settings);
  const minimized = useSidebar((s) => s.minimized);
  const sideForced = useSidebar((s) => s.forced);
  const queueSide = useQueue((s) => s.panel?.side ?? null);
  const keymap = useMemo(() => buildKeymap(settings.keys), [settings.keys]);
  const { show_hidden, dirs_first, show_parent_row } = settings.panels;
  const quickMode = settings.behavior.quick_search;

  useEffect(initDnd, []);

  useEffect(() => {
    if (usePanels.getState().roots) refreshAll();
  }, [show_hidden, dirs_first, show_parent_row]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || modalOpen() || useUi.getState().contextMenu) return;
      if ((e.target as HTMLElement | null)?.closest?.(".term-pane")) {
        const combo = comboFromEvent(e);
        const id = combo && TERM_PASS.has(combo) ? keymap.get(combo) : undefined;
        if (id) {
          e.preventDefault();
          runCommand(id, combo!);
        }
        return;
      }
      if (e.key === "Escape") {
        if (useUi.getState().openMenu) useUi.setState({ openMenu: null });
        else clearQuick(usePanels.getState().activeSide);
        return;
      }
      const editable = isEditable(e.target);
      const combo = comboFromEvent(e);
      if (!combo) return;
      const plain = !e.ctrlKey && !e.altKey && !e.metaKey;
      if (editable && (plain || TEXT_EDIT_KEYS.has(combo))) return;

      const side = usePanels.getState().activeSide;
      if (combo === "Backspace" && quickBackspace(side)) {
        e.preventDefault();
        return;
      }
      const printable = e.key.length === 1 && e.key !== " " && !combo.startsWith("Num");
      if (printable && ((quickMode === "typing" && plain) || (quickMode === "ctrl_alt" && e.ctrlKey && e.altKey))) {
        e.preventDefault();
        void quickSearch(side, e.key);
        return;
      }
      const id = keymap.get(combo);
      if (id) {
        e.preventDefault();
        runCommand(id, combo);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [keymap, quickMode]);

  const ui = settings.interface;
  const sideItems = sideCount(minimized, settings.pinned_files);
  return (
    <div className="app" data-layout={settings.panels.layout}>
      {ui.menu_bar && <MenuBar />}
      {ui.toolbar && <Toolbar />}
      <div className="workspace">
        <main className="panels">
          {(["left", "right"] as const).map((side) => (
            <Fragment key={side}>
              <div className="panel-slot" hidden={queueSide === side}>
                <Panel side={side} />
              </div>
              {queueSide === side && <QueuePanel />}
            </Fragment>
          ))}
        </main>
        {sideVisible(ui.side_bar, sideItems, sideForced) && <SideBar />}
      </div>
      <QueueDock />
      <JobsPanel />
      {ui.command_line && <CommandLine />}
      {ui.fn_bar && <FnBar />}
      <SettingsDialog />
      <CommandPalette />
      <PromptDialog />
      <OpDialog />
      <FavoritesDialog />
      <SearchDialog />
      <ViewerDialog />
      <PackDialog />
      <AttrsDialog />
      <PropsDialog />
      <OpenWithDialog />
      <PlacesDialog />
      <DiskUsageDialog />
      <ColumnSetsDialog />
      <OrganizeDialog />
      <RemoteDialog />
      <ConnPromptDialog />
      <FeatureRoots />
      <ContextMenu />
      <Toasts />
    </div>
  );
}
