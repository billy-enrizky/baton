import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { MermaidBlock } from "../src/workspace/MermaidBlock";
import type { MermaidEngine, PreparedMermaid } from "../src/workspace/mermaidModel";

const dom = new JSDOM("<!doctype html><html><body><div id=\"root\"></div></body></html>", {
  url: "https://example.test",
});
const previous = { window: globalThis.window, document: globalThis.document };
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterAll(() => {
  Object.assign(globalThis, previous);
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("mermaid block DOM controls", () => {
  test("renders the diagram, toggles its source, and mounts again on return", async () => {
    const gate = deferred<PreparedMermaid>();
    const sources: string[] = [];
    let destroyed = 0;
    const engine: MermaidEngine = {
      prepare: () => gate.promise,
      typeOf: () => "flowchart",
    };
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\n  A --> B"} engine={engine} />);
    });
    expect(document.querySelector("[data-rich-block='mermaid']")).not.toBeNull();
    expect(document.querySelector("[data-mermaid-state='loading']")).not.toBeNull();
    expect(document.querySelector(".mermaid-block__status")?.textContent).toBe(
      "Rendering diagram...",
    );

    await act(async () => {
      gate.resolve({
        type: "flowchart",
        mount(container, source, options) {
          sources.push(source);
          const svg = dom.window.document.createElementNS("http://www.w3.org/2000/svg", "svg");
          svg.setAttribute("data-fake-diagram", "");
          container.append(svg);
          options?.onRender?.({ width: 120, height: 80, type: "flowchart" });
          return () => {
            destroyed += 1;
          };
        },
      });
    });
    expect(document.querySelector("[data-mermaid-state='ready']")).not.toBeNull();
    expect(document.querySelector("[data-mermaid-diagram] svg[data-fake-diagram]")).not.toBeNull();
    expect(document.querySelector(".rich-block__title")?.textContent).toBe("flowchart");
    expect(document.querySelector(".mermaid-block__status")).toBeNull();

    const toggle = document.querySelector<HTMLButtonElement>("[data-action='toggle-mermaid-code']");
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    await act(async () => {
      toggle?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(toggle?.textContent).toContain("Show diagram");
    expect(document.querySelector(".rich-block__code")?.textContent).toContain("flowchart LR");
    expect(document.querySelector("[data-mermaid-diagram]")).toBeNull();
    expect(destroyed).toBe(1);

    await act(async () => {
      toggle?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(sources.length).toBe(2);
    expect(document.querySelector("[data-mermaid-diagram] svg[data-fake-diagram]")).not.toBeNull();
    await act(async () => root.unmount());
  });

  test("clears the previous diagram while the next source renders", async () => {
    const first = deferred<PreparedMermaid>();
    const second = deferred<PreparedMermaid>();
    let call = 0;
    const engine: MermaidEngine = {
      prepare: () => (call++ === 0 ? first.promise : second.promise),
      typeOf: () => "flowchart",
    };
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\n  A --> B"} engine={engine} />);
    });
    await act(async () => {
      first.resolve({
        type: "flowchart",
        mount(container, _source, options) {
          const svg = dom.window.document.createElementNS("http://www.w3.org/2000/svg", "svg");
          svg.setAttribute("data-first-diagram", "");
          container.append(svg);
          options?.onRender?.({ width: 120, height: 80, type: "flowchart" });
          return () => {};
        },
      });
    });
    expect(document.querySelector("[data-first-diagram]")).not.toBeNull();

    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\n  A --> C"} engine={engine} />);
    });
    expect(document.querySelector("[data-mermaid-state='loading']")).not.toBeNull();
    expect(document.querySelector("[data-mermaid-diagram] svg")).toBeNull();
    await act(async () => root.unmount());
  });

  test("shows the reason and the source when a diagram is rejected", async () => {
    const engine: MermaidEngine = {
      prepare: () => Promise.reject(new Error("Baton cannot draw this diagram type.")),
      typeOf: () => null,
    };
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"not a diagram"} engine={engine} />);
    });
    expect(document.querySelector("[data-mermaid-state='error']")).not.toBeNull();
    expect(document.querySelector("[data-mermaid-error]")?.textContent).toContain(
      "Baton cannot draw this diagram type.",
    );
    expect(document.querySelector("[data-mermaid-error] .rich-block__code")?.textContent).toContain(
      "not a diagram",
    );
    expect(
      document.querySelector<HTMLElement>("[data-mermaid-diagram]")?.hasAttribute("hidden"),
    ).toBe(true);
    await act(async () => root.unmount());
  });

  test("a draw error from the renderer becomes the error state", async () => {
    const engine: MermaidEngine = {
      prepare: async () => ({
        type: "flowchart",
        mount(_container, _source, options) {
          options?.onError?.("Parse error on line 1");
          return () => {};
        },
      }),
      typeOf: () => "flowchart",
    };
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\n  A -->"} engine={engine} />);
    });
    expect(document.querySelector("[data-mermaid-state='error']")).not.toBeNull();
    expect(document.querySelector("[data-mermaid-error]")?.textContent).toContain(
      "Parse error on line 1",
    );
    await act(async () => root.unmount());
  });
});
