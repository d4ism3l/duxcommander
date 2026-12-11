import { afterEach, describe, expect, it, vi } from "vitest";

import { api } from "../ipc";
import { authorityOf, autoReconnects, disconnectRemote, isDropped, markConnected, reconnect, useLinks } from "./remote";
import { updateSettings } from "./settings";
import { useUi } from "./ui";

const info = { authority: "sftp://yo@nas", label: "Nas", home: "sftp://yo@nas/home/yo", closed: false };

afterEach(() => vi.restoreAllMocks());

describe("reconexión de conexiones remotas", () => {
  it("saca la autoridad de rutas remotas y reconoce las caídas", () => {
    expect(authorityOf("sftp://yo@nas:2222/srv/www")).toBe("sftp://yo@nas:2222");
    expect(authorityOf("ftps://web.example")).toBe("ftps://web.example");
    expect(authorityOf("/home/yo")).toBeNull();
    expect(isDropped("connection_lost")).toBe(true);
    expect(isDropped("io:broken pipe")).toBe(true);
    expect(isDropped("auth_failed")).toBe(false);
  });

  it("reintenta hasta conectar y no insiste si la autenticación falla", async () => {
    updateSettings((d) => {
      d.connections.reconnect_attempts = 3;
      d.connections.reconnect_delay = 1;
    });
    vi.useFakeTimers();
    const call = vi.spyOn(api, "remoteReconnect").mockRejectedValueOnce("timeout").mockResolvedValueOnce(info);
    const done = reconnect("sftp://yo@nas");
    await vi.advanceTimersByTimeAsync(1500);
    expect(await done).toBe(true);
    expect(call).toHaveBeenCalledTimes(2);
    expect(useLinks.getState().by["sftp://yo@nas"]).toMatchObject({ state: "ok" });

    call.mockReset().mockRejectedValue("auth_failed");
    expect(await reconnect("sftp://yo@nas")).toBe(false);
    expect(call).toHaveBeenCalledTimes(1);
    expect(useLinks.getState().by["sftp://yo@nas"]).toMatchObject({ state: "failed", error: "auth_failed" });
    vi.useRealTimers();
  });

  it("avisa cuando el reenvío de agente se activó por ~/.ssh/config", () => {
    useUi.setState({ toasts: [] });
    markConnected("sftp://yo@nas", info);
    expect(useUi.getState().toasts).toHaveLength(0);
    markConnected("sftp://yo@nas", { ...info, forward_agent_auto: true });
    expect(useUi.getState().toasts.map((t) => t.text).join()).toContain("ForwardAgent");
  });

  it("las llamadas simultáneas comparten el intento", async () => {
    const call = vi.spyOn(api, "remoteReconnect").mockResolvedValue(info);
    const [a, b] = await Promise.all([reconnect("sftp://yo@nas"), reconnect("sftp://yo@nas")]);
    expect(a && b).toBe(true);
    expect(call).toHaveBeenCalledTimes(1);
  });

  it("no se reconecta sola si el usuario desconectó o lo desactivó", async () => {
    vi.spyOn(api, "remoteDisconnect").mockResolvedValue(true);
    updateSettings((d) => {
      d.connections.auto_reconnect = true;
    });
    markConnected("sftp://yo@nas");
    expect(autoReconnects("sftp://yo@nas", "connection_lost")).toBe(true);
    expect(autoReconnects("sftp://yo@nas", "auth_failed")).toBe(false);
    await disconnectRemote("sftp://yo@nas");
    expect(autoReconnects("sftp://yo@nas", "connection_lost")).toBe(false);
    markConnected("sftp://yo@nas");
    updateSettings((d) => {
      d.connections.auto_reconnect = false;
    });
    expect(autoReconnects("sftp://yo@nas", "connection_lost")).toBe(false);
  });
});
