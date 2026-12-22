import { useEffect, useState } from "react";
import { request, type EffortCatalog, type Harness, type ModelCatalog } from "./catalog";

type BridgeState =
  | { kind: "connecting" }
  | { kind: "connected" }
  | { kind: "unavailable"; detail: string };

export function App() {
  const version = chrome.runtime.getManifest().version;
  const [bridge, setBridge] = useState<BridgeState>({ kind: "connecting" });
  const [harnesses, setHarnesses] = useState<Harness[]>([]);
  const [selected, setSelected] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [model, setModel] = useState("");
  const [efforts, setEfforts] = useState<string[]>([]);
  const [effort, setEffort] = useState("default");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    const load = async () => {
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
        const catalog = await request<{ harnesses: Harness[] }>("harnesses");
        if (!active) return;
        setHarnesses(catalog.harnesses);
        const first = catalog.harnesses[0];
        if (first) {
          setSelected(first.id);
          await loadHarness(first);
        }
      } catch (caught) {
        if (active) setError(String(caught));
      }
    };
    void load();
    return () => {
      active = false;
    };
  }, []);

  async function loadHarness(harness: Harness) {
    setError(null);
    if (harness.kind === "configured") {
      setModels(harness.model ? [harness.model] : []);
      setModel(harness.model ?? "");
      setEfforts(harness.effort.values);
      setEffort(harness.effort.values[0] ?? "default");
      return;
    }
    try {
      const [modelCatalog, effortCatalog] = await Promise.all([
        request<ModelCatalog>("models", { provider: harness.id }),
        request<EffortCatalog>("efforts", { provider: harness.id }),
      ]);
      setModels(modelCatalog.models);
      setModel(modelCatalog.current);
      setEfforts(effortCatalog.effort.values);
      setEffort(effortCatalog.effort.values[0] ?? "default");
    } catch (caught) {
      setError(String(caught));
    }
  }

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
      <section className="catalog" aria-label="Harness catalog">
        <h2>Harness</h2>
        {error ? (
          <p className="catalog__error" role="alert">
            {error}
          </p>
        ) : null}
        <ul className="harness-list">
          {harnesses.map((harness) => (
            <li key={harness.id}>
              <button
                type="button"
                data-harness={harness.id}
                aria-pressed={selected === harness.id}
                onClick={() => {
                  setSelected(harness.id);
                  void loadHarness(harness);
                }}
              >
                <strong>{harness.name}</strong>
                <span>{harness.auth.description}</span>
              </button>
            </li>
          ))}
        </ul>
        <div className="picker-row">
          <label>
            Model
            <select name="model" value={model} onChange={(event) => setModel(event.target.value)}>
              {models.map((entry) => (
                <option key={entry} value={entry}>
                  {entry}
                </option>
              ))}
            </select>
          </label>
          <label>
            Effort
            <select
              name="effort"
              value={effort}
              onChange={(event) => setEffort(event.target.value)}
            >
              {efforts.map((entry) => (
                <option key={entry} value={entry}>
                  {entry}
                </option>
              ))}
            </select>
          </label>
        </div>
      </section>
    </main>
  );
}
