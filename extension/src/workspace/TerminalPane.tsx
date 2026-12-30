import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { request } from "./catalog";
import { transportDetailMessage } from "./hostHealth";
import { BusyLabel, Spinner } from "./Spinner";

type PtySnapshot = {
  id: string;
  output: string;
  truncated: boolean;
  finished: boolean;
  exit: { code: number; signal: string | null } | null;
};

type Match = { row: number; col: number };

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

function findMatches(term: Terminal, query: string): Match[] {
  const needle = query.toLowerCase();
  if (!needle) return [];
  const matches: Match[] = [];
  const buffer = term.buffer.active;
  for (let row = 0; row < buffer.length; row++) {
    const line = buffer.getLine(row);
    if (!line) continue;
    const text = line.translateToString(true).toLowerCase();
    let col = text.indexOf(needle);
    while (col >= 0) {
      matches.push({ row, col });
      col = text.indexOf(needle, col + needle.length);
    }
  }
  return matches;
}

export function TerminalPane({ cwd, onClose }: { cwd: string; onClose: () => void }) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const idRef = useRef<string | null>(null);
  const matchesRef = useRef<Match[]>([]);
  const matchIndexRef = useRef(0);
  const lastQueryRef = useRef("");
  const [status, setStatus] = useState("opening");
  const [closing, setClosing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<{ index: number; count: number } | null>(null);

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
    term.attachCustomKeyEventHandler((event) => {
      // Alt+T is the workspace terminal toggle, not a terminal keystroke.
      if (event.type === "keydown" && event.altKey && event.code === "KeyT") {
        return false;
      }
      return true;
    });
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
    if (closing) return;
    setClosing(true);
    const id = idRef.current;
    try {
      if (id) {
        try {
          await request("pty-close", { id });
        } catch {
          // The host may already have reaped the child.
        }
      }
      await chrome.storage.local.remove("ptyId");
    } finally {
      idRef.current = null;
      setClosing(false);
      onClose();
    }
  }

  function runSearch(direction: "next" | "previous", value = query) {
    const term = termRef.current;
    if (!term) return;
    const found = findMatches(term, value);
    matchesRef.current = found;
    if (found.length === 0) {
      matchIndexRef.current = 0;
      setResults({ index: 0, count: 0 });
      return;
    }
    let next: number;
    if (value !== lastQueryRef.current) {
      next = direction === "next" ? 0 : found.length - 1;
    } else {
      next =
        direction === "next"
          ? (matchIndexRef.current + 1) % found.length
          : (matchIndexRef.current - 1 + found.length) % found.length;
    }
    matchIndexRef.current = next;
    lastQueryRef.current = value;
    const match = found[next];
    if (!match) return;
    setResults({ index: next, count: found.length });
    term.select(match.col, match.row, value.length);
    const viewport = term.buffer.active.viewportY;
    if (match.row < viewport || match.row >= viewport + term.rows) {
      term.scrollLines(match.row - viewport - Math.floor(term.rows / 2));
    }
  }

  return (
    <div
      className="terminal-pane"
      onKeyDownCapture={(event) => {
        if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f") {
          event.preventDefault();
          event.stopPropagation();
          setSearchOpen(true);
        }
      }}
    >
      <div className="terminal-header">
        <h2>Terminal</h2>
        <span
          data-state={status}
          className={status === "opening" ? "loading-line" : undefined}
          aria-busy={status === "opening" || undefined}
        >
          {status === "opening" ? <Spinner /> : null}
          {status}
        </span>
        <button
          type="button"
          data-action="terminal-search"
          onClick={() => setSearchOpen((current) => !current)}
        >
          Find
        </button>
        <button
          type="button"
          data-action="close-terminal"
          onClick={() => void close()}
          disabled={closing}
          aria-busy={closing || undefined}
        >
          {closing ? <BusyLabel>Closing...</BusyLabel> : "Close terminal"}
        </button>
      </div>
      {searchOpen ? (
        <div className="terminal-search" data-terminal-search>
          <input
            type="search"
            name="terminalSearch"
            aria-label="Find in terminal"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              runSearch("next", event.target.value);
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                runSearch(event.shiftKey ? "previous" : "next");
              } else if (event.key === "Escape") {
                setSearchOpen(false);
              }
            }}
          />
          <span data-terminal-search-results>
            {results ? `${results.count === 0 ? 0 : results.index + 1}/${results.count}` : "0/0"}
          </span>
          <button
            type="button"
            data-action="terminal-find-previous"
            onClick={() => runSearch("previous")}
          >
            Previous
          </button>
          <button
            type="button"
            data-action="terminal-find-next"
            onClick={() => runSearch("next")}
          >
            Next
          </button>
        </div>
      ) : null}
      {error ? (
        <p className="workspace__error" role="alert">
          {transportDetailMessage(error)}
        </p>
      ) : null}
      <div ref={hostRef} className="terminal-host" />
    </div>
  );
}
