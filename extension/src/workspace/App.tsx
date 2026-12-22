import { useEffect, useState } from "react";

type BridgeState =
  | { kind: "connecting" }
  | { kind: "connected" }
  | { kind: "unavailable"; detail: string };

export function App() {
  const version = chrome.runtime.getManifest().version;
  const [bridge, setBridge] = useState<BridgeState>({ kind: "connecting" });

  useEffect(() => {
    let active = true;
    const check = async () => {
      try {
        const reply = await chrome.runtime.sendMessage({
          type: "baton-request",
          request: { v: 1, kind: "request", id: 1, command: "status" },
        });
        if (!active) return;
        if (reply?.ok && reply.response?.ok) {
          setBridge({ kind: "connected" });
        } else {
          setBridge({
            kind: "unavailable",
            detail: reply?.error ?? reply?.response?.error?.message ?? "no response",
          });
        }
      } catch (error) {
        if (active) setBridge({ kind: "unavailable", detail: String(error) });
      }
    };
    void check();
    return () => {
      active = false;
    };
  }, []);

  const status =
    bridge.kind === "connecting"
      ? "Contacting the local Baton host..."
      : bridge.kind === "connected"
        ? "Baton host reachable"
        : "Baton host not reachable";

  return (
    <main className="workspace">
      <header className="workspace__header">
        <h1>Baton</h1>
        <span className="workspace__version">v{version}</span>
      </header>
      <section className="workspace__status" aria-live="polite" data-state={bridge.kind}>
        <h2>Browser workspace</h2>
        <p>{status}</p>
        {bridge.kind === "unavailable" ? (
          <p className="workspace__detail">{bridge.detail}</p>
        ) : null}
      </section>
    </main>
  );
}
