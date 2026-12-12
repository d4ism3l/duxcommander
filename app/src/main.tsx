import React from "react";
import ReactDOM from "react-dom/client";

import "./styles.css";
import { App } from "./App";
import { QuickWindow } from "./components/QuickWindow";
import { registerCommands } from "./commands";
import { FEATURE_COMMANDS } from "./features/commands-all";
import { initBackend } from "./ipc";
import { loadPending } from "./store/ops";
import { initPanels } from "./store/panels";
import { startRemoteWatch } from "./store/remoteWatch";
import { initSettings } from "./store/settings";
import { isQuickWindow } from "./quickLink";
import { startQuickWindowSync } from "./store/quickWindow";

/** El menú propio del navegador no sale en ninguna parte: los menús son los de la app. */
window.addEventListener("contextmenu", (e) => e.preventDefault(), { capture: true });

async function start(): Promise<void> {
  await initBackend();
  if (isQuickWindow()) {
    await initSettings();
    ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
      <React.StrictMode>
        <QuickWindow />
      </React.StrictMode>,
    );
    return;
  }
  registerCommands(FEATURE_COMMANDS);
  await initSettings();
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
  await initPanels();
  startRemoteWatch();
  startQuickWindowSync();
  void loadPending();
}

void start();
