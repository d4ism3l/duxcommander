import React from "react";
import ReactDOM from "react-dom/client";

import "./styles.css";
import { App } from "./App";
import { registerCommands } from "./commands";
import { FEATURE_COMMANDS } from "./features/commands-all";
import { initBackend } from "./ipc";
import { loadPending } from "./store/ops";
import { initPanels } from "./store/panels";
import { startRemoteWatch } from "./store/remoteWatch";
import { initSettings } from "./store/settings";

async function start(): Promise<void> {
  registerCommands(FEATURE_COMMANDS);
  await initBackend();
  await initSettings();
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
  await initPanels();
  startRemoteWatch();
  void loadPending();
}

void start();
