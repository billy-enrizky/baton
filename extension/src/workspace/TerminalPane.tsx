import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { request } from "./catalog";

type PtySnapshot = {
  id: string;
  output: string;
  truncated: boolean;
  finished: boolean;
  exit: { code: number; signal: string | null } | null;
};

function encode(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function decode(value: string): Uint8Array {
  const binary = atob(value);
  return Uint8Array.from(binary, (char) => char.charCodeAt(0));
}

export function TerminalPane({ cwd, onClose }: { cwd: string; onClose: () => void }) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const idRef = useRef<string | null>(null);
  const [status, setStatus] = useState("opening");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    let timer = 0;
    const term = new Terminal({
      convertEol: true,
      cursorBlink: false,
      fontSize: 13,
      scrollback: 5000,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    termRef.current = term;
    fitRef.current = fit;
    if (hostRef.current) {
      term.open(hostRef.current);
      fit.fit();
    }

    const start = async () => {
      try {
        const stored = await chrome.storage.local.get("ptyId");
        let id = typeof stored.ptyId === "string" ? stored.ptyId : null;
        if (id) {
          let attached = false;
          for (let attempt = 0; attempt < 5 && active; attempt++) {
            try {
              const snapshot = await request<PtySnapshot>("pty-attach", { id });
              if (snapshot.output) term.write(decode(snapshot.output));
              attached = true;
              break;
            } catch {
              await new Promise((resolve) => setTimeout(resolve, 200));
            }
          }
          if (!attached) {
            id = null;
            await chrome.storage.local.remove("ptyId");
          }
        }
        if (!id) {
          const opened = await request<{ id: string }>("pty-open", {
            cwd: cwd || undefined,
            cols: term.cols,
            rows: term.rows,
          });
          id = opened.id;
          await chrome.storage.local.set({ ptyId: id });
          const snapshot = await request<PtySnapshot>("pty-attach", { id });
          if (snapshot.output) term.write(decode(snapshot.output));
        }
        if (!active) return;
        idRef.current = id;
        setStatus("open");
        term.onData((data) => {
          const current = idRef.current;
          if (current) void request("pty-write", { id: current, data: encode(data) });
        });
        const tick = async () => {
          try {
            const snapshot = await request<PtySnapshot>("pty-snapshot", { id });
            if (!active) return;
            if (snapshot.output) term.write(decode(snapshot.output));
            if (snapshot.finished) {
              setStatus("finished");
              return;
            }
          } catch (caught) {
            if (!active) return;
            setError(String(caught));
            setStatus("error");
            return;
          }
          timer = window.setTimeout(() => void tick(), 50);
        };
        void tick();
      } catch (caught) {
        if (!active) return;
        setError(String(caught));
        setStatus("error");
      }
    };
    void start();

    const observer = new ResizeObserver(() => {
      if (!fitRef.current || !termRef.current) return;
      fitRef.current.fit();
      const id = idRef.current;
      if (id) {
        void request("pty-resize", {
          id,
          cols: termRef.current.cols,
          rows: termRef.current.rows,
        });
      }
    });
    if (hostRef.current) observer.observe(hostRef.current);

    return () => {
      active = false;
      window.clearTimeout(timer);
      observer.disconnect();
      term.dispose();
    };
  }, []);

  async function close() {
    const id = idRef.current;
    if (id) {
      try {
        await request("pty-close", { id });
      } catch {
        // The host may already have reaped the child.
      }
    }
    await chrome.storage.local.remove("ptyId");
    idRef.current = null;
    onClose();
  }

  return (
    <div className="terminal-pane">
      <div className="terminal-header">
        <h2>Terminal</h2>
        <span data-state={status}>{status}</span>
        <button type="button" data-action="close-terminal" onClick={() => void close()}>
          Close terminal
        </button>
      </div>
      {error ? (
        <p className="catalog__error" role="alert">
          {error}
        </p>
      ) : null}
      <div ref={hostRef} className="terminal-host" />
    </div>
  );
}
