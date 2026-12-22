export function App() {
  const version = chrome.runtime.getManifest().version;

  return (
    <main className="workspace">
      <header className="workspace__header">
        <h1>Baton</h1>
        <span className="workspace__version">v{version}</span>
      </header>
      <section className="workspace__status" aria-live="polite">
        <h2>Browser workspace</h2>
        <p>The local host bridge is not connected yet.</p>
      </section>
    </main>
  );
}
