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

function readyEngine(): MermaidEngine {
  return {
    prepare: async () => ({
      type: "flowchart",
      mount(container, _source, options) {
        const svg = dom.window.document.createElementNS("http://www.w3.org/2000/svg", "svg");
        svg.setAttribute("class", "pele");
        svg.setAttribute("viewBox", "0 0 400 200");
        svg.setAttribute("width", "400");
        svg.setAttribute("height", "200");
        const node = dom.window.document.createElementNS("http://www.w3.org/2000/svg", "g");
        node.setAttribute("class", "pele-node");
        svg.append(node);
        container.append(svg);
        options?.onRender?.({ width: 400, height: 200, type: "flowchart" });
        return () => {};
      },
    }),
    typeOf: () => "flowchart",
  };
}

function click(element: Element) {
  element.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
}

function press(element: Element, key: string) {
  element.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key, bubbles: true }));
}

function pointer(
  element: Element,
  type: "pointerdown" | "pointermove" | "pointerup",
  x: number,
  y: number,
) {
  element.dispatchEvent(
    new dom.window.PointerEvent(type, {
      bubbles: true,
      cancelable: true,
      clientX: x,
      clientY: y,
      button: 0,
      pointerId: 1,
    }),
  );
}

describe("diagram viewer DOM", () => {
  test("expands into a full-window viewer with zoom controls and closes on Escape", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\n  A --> B"} engine={readyEngine()} />);
    });
    const expand = document.querySelector<HTMLButtonElement>("[data-action='expand-mermaid']");
    expect(expand).not.toBeNull();
    expand!.focus();
    await act(async () => click(expand!));

    const dialog = document.querySelector<HTMLElement>("[data-diagram-viewer]");
    expect(dialog).not.toBeNull();
    expect(dialog!.getAttribute("role")).toBe("dialog");
    expect(dialog!.getAttribute("aria-modal")).toBe("true");
    expect(dialog!.parentElement).toBe(dom.window.document.body);
    expect(document.querySelector("[data-diagram-title]")?.textContent).toBe("flowchart diagram");
    expect(
      document.querySelector("[data-diagram-content] svg")?.getAttribute("viewBox"),
    ).toBe("0 0 400 200");
    expect(document.querySelector("[data-diagram-zoom]")?.textContent).toBe("100%");
    expect(document.activeElement).toBe(dialog);
    expect(document.body.style.overflow).toBe("hidden");

    const frame = document.querySelector<HTMLElement>("[data-diagram-frame]")!;
    expect(frame.style.width).toBe("400px");
    expect(frame.style.height).toBe("200px");

    const zoomIn = document.querySelector<HTMLButtonElement>("[data-action='diagram-zoom-in']")!;
    await act(async () => click(zoomIn));
    expect(document.querySelector("[data-diagram-zoom]")?.textContent).toBe("125%");
    expect(frame.style.width).toBe("500px");
    expect(frame.style.height).toBe("250px");

    const zoomOut = document.querySelector<HTMLButtonElement>("[data-action='diagram-zoom-out']")!;
    await act(async () => click(zoomOut));
    expect(document.querySelector("[data-diagram-zoom]")?.textContent).toBe("100%");

    const fit = document.querySelector<HTMLButtonElement>("[data-action='diagram-fit']")!;
    expect(fit.getAttribute("aria-disabled")).toBe("true");
    expect(fit.disabled).toBe(false);
    await act(async () => click(zoomIn));
    expect(fit.getAttribute("aria-disabled")).toBe("false");
    fit.focus();
    await act(async () => click(fit));
    expect(document.querySelector("[data-diagram-zoom]")?.textContent).toBe("100%");
    expect(document.activeElement).toBe(fit);
    expect(fit.getAttribute("aria-disabled")).toBe("true");

    await act(async () => press(dialog!, "+"));
    expect(document.querySelector("[data-diagram-zoom]")?.textContent).toBe("125%");
    await act(async () => press(dialog!, "0"));
    expect(document.querySelector("[data-diagram-zoom]")?.textContent).toBe("100%");

    await act(async () => press(dialog!, "Escape"));
    expect(document.querySelector("[data-diagram-viewer]")).toBeNull();
    expect(document.activeElement).toBe(expand);
    expect(document.body.style.overflow).toBe("");
    await act(async () => root.unmount());
  });

  test("opens from the diagram canvas and closes from the empty stage", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\n  A --> B"} engine={readyEngine()} />);
    });
    const canvas = document.querySelector<HTMLElement>("[data-mermaid-diagram]")!;
    await act(async () => click(canvas));
    expect(document.querySelector("[data-diagram-viewer]")).not.toBeNull();

    const stage = document.querySelector<HTMLElement>("[data-diagram-stage]")!;
    await act(async () => {
      pointer(stage, "pointerdown", 5, 5);
      pointer(stage, "pointerup", 5, 5);
    });
    expect(document.querySelector("[data-diagram-viewer]")).toBeNull();

    // A press that drags across the stage pans instead of closing.
    await act(async () => click(canvas));
    const draggedStage = document.querySelector<HTMLElement>("[data-diagram-stage]")!;
    await act(async () => {
      pointer(draggedStage, "pointerdown", 10, 10);
      pointer(draggedStage, "pointermove", 40, 40);
      pointer(draggedStage, "pointerup", 40, 40);
    });
    expect(document.querySelector("[data-diagram-viewer]")).not.toBeNull();
    await act(async () => {
      pointer(draggedStage, "pointerdown", 5, 5);
      pointer(draggedStage, "pointerup", 5, 5);
    });
    expect(document.querySelector("[data-diagram-viewer]")).toBeNull();

    // The close button routes through the same close path.
    await act(async () => click(canvas));
    const close = document.querySelector<HTMLButtonElement>("[data-action='diagram-close']")!;
    await act(async () => click(close));
    expect(document.querySelector("[data-diagram-viewer]")).toBeNull();
    await act(async () => root.unmount());
  });

  test("zooms at the pointer on ctrl wheel", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\\n  A --> B"} engine={readyEngine()} />);
    });
    const expand = document.querySelector<HTMLButtonElement>("[data-action='expand-mermaid']")!;
    await act(async () => click(expand));
    const stage = document.querySelector<HTMLElement>("[data-diagram-stage]")!;
    const wheel = new dom.window.WheelEvent("wheel", {
      deltaY: -100,
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      stage.dispatchEvent(wheel);
    });
    expect(wheel.defaultPrevented).toBe(true);
    expect(document.querySelector("[data-diagram-zoom]")?.textContent).toBe("195%");
    await act(async () => root.unmount());
  });

  test("hides the expand control while the source is shown", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\n  A --> B"} engine={readyEngine()} />);
    });
    expect(document.querySelector("[data-action='expand-mermaid']")).not.toBeNull();
    const toggle = document.querySelector<HTMLButtonElement>("[data-action='toggle-mermaid-code']")!;
    await act(async () => click(toggle));
    expect(document.querySelector("[data-action='expand-mermaid']")).toBeNull();
    await act(async () => click(toggle));
    expect(document.querySelector("[data-action='expand-mermaid']")).not.toBeNull();
    await act(async () => root.unmount());
  });

  test("keeps window shortcuts out while the dialog is open and closes on Escape from body", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MermaidBlock source={"flowchart LR\n  A --> B"} engine={readyEngine()} />);
    });
    const expand = document.querySelector<HTMLButtonElement>("[data-action='expand-mermaid']")!;
    await act(async () => click(expand));
    expect(document.querySelector("[data-diagram-viewer]")).not.toBeNull();
    const seen: string[] = [];
    const listener = (event: Event) => seen.push((event as KeyboardEvent).key);
    dom.window.addEventListener("keydown", listener);
    await act(async () => {
      document.body.dispatchEvent(
        new dom.window.KeyboardEvent("keydown", {
          key: "k",
          ctrlKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    expect(seen).toEqual([]);
    await act(async () => {
      document.body.dispatchEvent(
        new dom.window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(document.querySelector("[data-diagram-viewer]")).toBeNull();
    dom.window.removeEventListener("keydown", listener);
    await act(async () => root.unmount());
  });
});
