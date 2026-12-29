import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { StrictMode, act } from "react";
import { createRoot } from "react-dom/client";
import { MessageBody } from "../src/workspace/MessageBody";
import { sanitize } from "./sanitize";

const dom = new JSDOM("<!doctype html><html><body><div id=\"root\"></div></body></html>", {
  url: "https://example.test",
});
const previous = {
  window: globalThis.window,
  document: globalThis.document,
  navigator: globalThis.navigator,
  ResizeObserver: globalThis.ResizeObserver,
};
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
  navigator: dom.window.navigator,
  ResizeObserver: class {
    observe() {}
    disconnect() {}
  },
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterAll(() => {
  Object.assign(globalThis, previous);
});

describe("message body DOM controls", () => {
  test("StrictMode keeps the generated copy control live", async () => {
    const copied: string[] = [];
    Object.defineProperty(dom.window.navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          copied.push(text);
        },
      },
    });
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <StrictMode>
          <MessageBody text={"```rust\nfn main() {}\n```"} role="assistant" sanitize={sanitize} />
        </StrictMode>,
      );
    });
    const copy = document.querySelector<HTMLElement>(".code-block__copy");
    expect(copy).not.toBeNull();
    expect(copy?.textContent).toBe("Copy");
    await act(async () => {
      copy?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(copy?.textContent).toBe("Copied");
    expect(copied).toEqual(["fn main() {}"]);
    await act(async () => root.unmount());
  });

  test("a model-authored code-block class cannot become a control", async () => {
    const copied: string[] = [];
    Object.defineProperty(dom.window.navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          copied.push(text);
        },
      },
    });
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody
          text={'<div class="code-block"><span class="code-block__copy">Fake</span><pre><code>payload</code></pre></div>'}
          role="assistant"
          sanitize={sanitize}
        />,
      );
    });
    const fake = document.querySelector<HTMLElement>(".code-block__copy");
    expect(fake?.textContent).toBe("Fake");
    await act(async () => {
      fake?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
      fake?.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(fake?.textContent).toBe("Fake");
    expect(copied).toEqual([]);
    await act(async () => root.unmount());
  });
});

describe("rich transcript controls", () => {
  test("markdown task boxes toggle with a click and the keyboard", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody text={"- [ ] alpha\n- [x] beta"} role="assistant" sanitize={sanitize} />,
      );
    });
    const boxes = Array.from(document.querySelectorAll<HTMLElement>(".md-task"));
    expect(boxes.length).toBe(2);
    const first = boxes[0]!;
    expect(first.getAttribute("aria-checked")).toBe("false");
    await act(async () => {
      first.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(first.getAttribute("aria-checked")).toBe("true");
    expect(first.closest("li")?.classList.contains("md-task--done")).toBe(true);
    await act(async () => {
      first.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(first.getAttribute("aria-checked")).toBe("false");
    expect(first.closest("li")?.classList.contains("md-task--done")).toBe(false);
    await act(async () => root.unmount());
  });

  test("a chart fence renders inline SVG and toggles its series and source", async () => {
    const chart = JSON.stringify({
      type: "bar",
      title: "5K",
      categories: ["A", "B"],
      series: [
        { name: "S1", values: [1, 2] },
        { name: "S2", values: [3, 4] },
      ],
    });
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody text={"```chart\n" + chart + "\n```"} role="assistant" sanitize={sanitize} />,
      );
    });
    const block = document.querySelector("[data-rich-block='chart']");
    expect(block).not.toBeNull();
    expect(block?.querySelector("svg.chart__svg")).not.toBeNull();
    expect(block?.querySelectorAll("[data-chart-mark]").length).toBe(4);
    const legend = Array.from(block?.querySelectorAll<HTMLButtonElement>("[data-chart-legend]") ?? []);
    expect(legend.length).toBe(2);
    expect(legend[0]?.getAttribute("aria-pressed")).toBe("true");
    await act(async () => {
      legend[0]?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(legend[0]?.getAttribute("aria-pressed")).toBe("false");
    expect(block?.querySelectorAll("[data-chart-mark]").length).toBe(2);
    const toggle = block?.querySelector<HTMLButtonElement>("[data-action='toggle-rich-code']");
    await act(async () => {
      toggle?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(block?.querySelector(".rich-block__code")?.textContent).toContain('"type":"bar"');
    expect(block?.querySelector("svg.chart__svg")).toBeNull();
    await act(async () => {
      toggle?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(block?.querySelector("svg.chart__svg")).not.toBeNull();
    expect(block?.querySelector("details.chart__data table")).not.toBeNull();
    await act(async () => root.unmount());
  });

  test("a ui fence renders checklist, slider, and buttons that call handlers", async () => {
    const prompts: string[] = [];
    const urls: string[] = [];
    const ui = JSON.stringify({
      title: "Sunset",
      blocks: [
        { type: "checklist", items: ["QA pass", "Draft notes"] },
        {
          type: "slider",
          title: "Simulated date",
          min: 0,
          max: 364,
          value: 0,
          labels: [
            { at: 0, text: "January 1" },
            { at: 171, text: "June 21" },
          ],
        },
        {
          type: "buttons",
          items: [
            { label: "Explain more", prompt: "Explain the sunset shift" },
            { label: "Open results", url: "https://example.com/results" },
          ],
        },
      ],
    });
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody
          text={"```ui\n" + ui + "\n```"}
          role="assistant"
          sanitize={sanitize}
          onUsePrompt={(prompt) => prompts.push(prompt)}
          onOpenUrl={(url) => urls.push(url)}
        />,
      );
    });
    expect(document.querySelector("[data-rich-block='ui']")).not.toBeNull();
    expect(document.querySelector("[data-rich-checklist-count]")?.textContent).toBe("0 of 2 done");
    const checkbox = document.querySelector<HTMLInputElement>("[data-rich-check]");
    await act(async () => {
      checkbox?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(document.querySelector("[data-rich-checklist-count]")?.textContent).toBe("1 of 2 done");

    const slider = document.querySelector<HTMLInputElement>("[data-rich-slider]");
    expect(document.querySelector("[data-rich-slider-value]")?.textContent).toBe("January 1");
    const setValue = Object.getOwnPropertyDescriptor(
      dom.window.HTMLInputElement.prototype,
      "value",
    )?.set;
    await act(async () => {
      setValue?.call(slider, "171");
      slider?.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
    });
    expect(document.querySelector("[data-rich-slider-value]")?.textContent).toBe("June 21");

    const promptButton = document.querySelector<HTMLButtonElement>("[data-rich-action='prompt']");
    const urlButton = document.querySelector<HTMLButtonElement>("[data-rich-action='url']");
    await act(async () => {
      promptButton?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    await act(async () => {
      urlButton?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(prompts).toEqual(["Explain the sunset shift"]);
    expect(urls).toEqual(["https://example.com/results"]);
    expect(document.querySelector("[data-rich-notice]")?.textContent).toBe("Opened in a new tab");
    await act(async () => root.unmount());
  });


  test("prose math typesets after mount and keeps invalid TeX readable", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody
          text={"Energy $E=mc^2$ and bad $\\notacommand{x}$."}
          role="assistant"
          sanitize={sanitize}
        />,
      );
    });
    let ready = false;
    for (let attempt = 0; attempt < 100; attempt += 1) {
      if (document.querySelector(".md-math--typeset .katex")) {
        ready = true;
        break;
      }
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 10));
      });
    }
    expect(ready).toBe(true);
    expect(document.querySelector(".md-math--typeset .katex-html")).not.toBeNull();
    expect(document.querySelector(".md-math--typeset .katex-mathml math")).not.toBeNull();
    expect(document.querySelector(".md-math--invalid")?.textContent).toBe("\\notacommand{x}");
    await act(async () => root.unmount());
  });

  test("a line chart draws square marks and straight segment caps", async () => {
    const chart = JSON.stringify({
      type: "line",
      categories: ["A", "B", "C"],
      series: [{ name: "S", values: [1, null, 3] }],
    });
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody text={"```chart\n" + chart + "\n```"} role="assistant" sanitize={sanitize} />,
      );
    });
    const svg = document.querySelector<SVGSVGElement>("svg.chart__svg");
    expect(svg).not.toBeNull();
    expect(svg!.querySelectorAll("circle").length).toBe(0);
    const marks = Array.from(svg!.querySelectorAll("rect.chart__point"));
    expect(marks.length).toBe(2);
    expect(marks.every((mark) => mark.getAttribute("data-chart-isolated") === "true")).toBe(true);
    const line = svg!.querySelector(".chart__line");
    expect(line?.getAttribute("stroke-linecap")).toBe("butt");
    expect(line?.getAttribute("stroke-linejoin")).toBe("miter");
    await act(async () => root.unmount());
  });

  test("a live reply renders Markdown, keeps rich block state, and shows a trailing fence", async () => {
    const ui = JSON.stringify({
      blocks: [{ type: "checklist", items: ["Alpha", "Beta"] }],
    });
    const first = "Streaming intro\n\n```ui\n" + ui + "\n```\n\nTail";
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MessageBody text={first} role="assistant" live sanitize={sanitize} />);
    });
    expect(document.querySelector("pre.message-body__text")).toBeNull();
    expect(document.querySelector("[data-rich-block='ui']")).not.toBeNull();
    const checkbox = document.querySelector<HTMLInputElement>("[data-rich-check]");
    await act(async () => {
      checkbox?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(document.querySelector("[data-rich-checklist-count]")?.textContent).toBe(
      "1 of 2 done",
    );

    await act(async () => {
      root.render(
        <MessageBody
          text={first + "\n\nMore streamed text"}
          role="assistant"
          live
          sanitize={sanitize}
        />,
      );
    });
    expect(document.querySelector("[data-rich-block='ui']")).not.toBeNull();
    expect(document.querySelector("[data-rich-checklist-count]")?.textContent).toBe(
      "1 of 2 done",
    );
    expect(document.querySelector(".message-body__content")?.textContent).toContain(
      "More streamed text",
    );

    const partial = "Before\n\n```chart\n{\"type\":\"bar\"";
    await act(async () => {
      root.render(<MessageBody text={partial} role="assistant" live sanitize={sanitize} />);
    });
    expect(document.querySelector("[data-rich-block='chart']")).toBeNull();
    expect(document.querySelector(".message-body__prose pre > code")?.textContent).toContain(
      "type",
    );
    const complete =
      partial +
      ',"categories":["A"],"series":[{"name":"S","values":[2]}]}\n```';
    await act(async () => {
      root.render(<MessageBody text={complete} role="assistant" live sanitize={sanitize} />);
    });
    expect(document.querySelector("[data-rich-block='chart']")).not.toBeNull();
    await act(async () => root.unmount());
  });

  test("a live chart and ui block keep legend, checklist, and slider state across chunks", async () => {
    const chart = JSON.stringify({
      type: "bar",
      categories: ["A", "B"],
      series: [
        { name: "One", values: [1, 2] },
        { name: "Two", values: [3, 4] },
      ],
    });
    const ui = JSON.stringify({
      blocks: [
        { type: "checklist", items: ["Alpha", "Beta"] },
        {
          type: "slider",
          title: "Progress",
          min: 0,
          max: 10,
          value: 0,
          labels: [
            { at: 0, text: "Start" },
            { at: 5, text: "Middle" },
          ],
        },
      ],
    });
    const streamed = "```chart\n" + chart + "\n```\n\n```ui\n" + ui + "\n```";
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(<MessageBody text={streamed} role="assistant" live sanitize={sanitize} />);
    });
    const legend = document.querySelector<HTMLButtonElement>("[data-chart-legend='0']");
    const checkbox = document.querySelector<HTMLInputElement>("[data-rich-check]");
    const slider = document.querySelector<HTMLInputElement>("[data-rich-slider]");
    const setValue = Object.getOwnPropertyDescriptor(
      dom.window.HTMLInputElement.prototype,
      "value",
    )?.set;
    await act(async () => {
      legend?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    await act(async () => {
      checkbox?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    await act(async () => {
      setValue?.call(slider, "5");
      slider?.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
    });
    expect(legend?.getAttribute("aria-pressed")).toBe("false");
    expect(document.querySelectorAll("[data-rich-block='chart'] [data-chart-mark]").length).toBe(2);
    expect(document.querySelector("[data-rich-checklist-count]")?.textContent).toBe("1 of 2 done");
    expect(document.querySelector("[data-rich-slider-value]")?.textContent).toBe("Middle");

    await act(async () => {
      root.render(
        <MessageBody
          text={streamed + "\n\nA later streamed paragraph."}
          role="assistant"
          live
          sanitize={sanitize}
        />,
      );
    });
    expect(document.querySelector(".message-body__content")?.textContent).toContain(
      "A later streamed paragraph.",
    );
    expect(document.querySelector<HTMLButtonElement>("[data-chart-legend='0']")?.getAttribute("aria-pressed")).toBe(
      "false",
    );
    expect(document.querySelectorAll("[data-rich-block='chart'] [data-chart-mark]").length).toBe(2);
    expect(document.querySelector("[data-rich-checklist-count]")?.textContent).toBe("1 of 2 done");
    expect(document.querySelector<HTMLInputElement>("[data-rich-slider]")?.value).toBe("5");
    expect(document.querySelector("[data-rich-slider-value]")?.textContent).toBe("Middle");
    await act(async () => root.unmount());
  });

  test("a display equation expands into the zoomable viewer and closes on Escape", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody text={"Energy\n\n$$E = mc^2$$\n\nAfter"} role="assistant" sanitize={sanitize} />,
      );
    });
    let expand: HTMLButtonElement | null = null;
    for (let attempt = 0; attempt < 100; attempt += 1) {
      expand = document.querySelector<HTMLButtonElement>("[data-action='expand-math']");
      if (expand) break;
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 10));
      });
    }
    expect(expand).not.toBeNull();
    const span = document.querySelector(".md-math--display");
    expect(span?.getAttribute("aria-label")).toBe("Scroll display equation");
    expect(span?.getAttribute("tabindex")).toBe("0");
    expand!.focus();
    await act(async () => {
      expand!.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    const dialog = document.querySelector<HTMLElement>("[data-math-viewer]");
    expect(dialog).not.toBeNull();
    expect(dialog!.getAttribute("role")).toBe("dialog");
    expect(dialog!.parentElement).toBe(dom.window.document.body);
    expect(document.querySelector("[data-math-content] .katex")).not.toBeNull();
    expect(document.querySelector("[data-math-zoom]")?.textContent).toBe("100%");
    await act(async () => {
      dialog!.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(document.querySelector("[data-math-viewer]")).toBeNull();
    expect(document.activeElement).toBe(expand);
    await act(async () => root.unmount());
  });

  test("an invalid rich fence falls back to a plain code block", async () => {
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <MessageBody text={"```chart\nnot json\n```"} role="assistant" sanitize={sanitize} />,
      );
    });
    expect(document.querySelector("[data-rich-block]")).toBeNull();
    expect(document.querySelector(".message-body__prose pre > code")?.textContent).toContain("not json");
    await act(async () => root.unmount());
  });
});
