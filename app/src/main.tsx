import React from "react";
import ReactDOM from "react-dom/client";

import "./styles.css";
import { App } from "./App";
import { initBackend } from "./ipc";
import { initPanels } from "./store/panels";
import { initSettings } from "./store/settings";

async function start(): Promise<void> {
  await initBackend();
  await initSettings();
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>,
  );
  await initPanels();
}

void start();
