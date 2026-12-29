import { afterAll, describe, expect, test } from "bun:test";
import katex from "katex";
import { JSDOM } from "jsdom";
import { renderMarkdown } from "../src/workspace/markdown";
import { prepareMarkdownMath } from "../src/workspace/markdownMath";
import {
  MARKDOWN_MATH_KATEX_SETTINGS,
  typesetMathInElement,
  type MarkdownMathRenderer,
} from "../src/workspace/mathTypeset";
import { sanitizeMathHtml } from "../src/workspace/sanitize";
import { sanitize } from "./sanitize";

const dom = new JSDOM("<!doctype html><html><body></body></html>", {
  url: "https://example.test",
});
const previous = {
  window: globalThis.window,
  document: globalThis.document,
  navigator: globalThis.navigator,
};
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
  navigator: dom.window.navigator,
});

afterAll(() => {
  Object.assign(globalThis, previous);
});

function fixture(text: string): HTMLDivElement {
  const host = document.createElement("div");
  host.innerHTML = renderMarkdown(text, sanitize);
  document.body.append(host);
  return host;
}

function mathSources(html: string): string[] {
  const host = document.createElement("div");
  host.innerHTML = html;
  return Array.from(
    host.querySelectorAll<HTMLElement>("[data-baton-math]"),
    (element) => element.dataset.mathSource ?? "",
  );
}

function fakeRenderer(
  calls: string[],
  displayModes: boolean[],
): MarkdownMathRenderer {
  return {
    renderToString(tex, options) {
      calls.push(tex);
      displayModes.push(options?.displayMode === true);
      if (tex.includes("\\bad")) throw new Error("invalid formula");
      return `<span class="katex" style="color:inherit"><span class="katex-html" style="height:1em">${tex}</span><math xmlns="http://www.w3.org/1998/Math/MathML"><msup><mi>x</mi><mn>2</mn></msup></math></span>`;
    },
  };
}

describe("markdown prose math parsing", () => {
  test("reads the four delimiters models emit", () => {
    const html = renderMarkdown(
      "Inline $x^2$ and \\(y_1\\), display $$a+b$$ and \\[c\\].",
      sanitize,
    );
    expect(mathSources(html)).toEqual(["x^2", "y_1", "a+b", "c"]);
    expect((html.match(/data-math-display="true"/g) ?? []).length).toBe(2);
    expect(html).toContain('role="group"');
    expect(html).toContain('aria-label="Scroll display equation"');
  });

  test("reads display blocks and a math fence", () => {
    const html = renderMarkdown(
      "$$\n\\frac{a}{b}\n$$\n\n\\[\n\\begin{aligned} a &= b \\\\ c &= d \\end{aligned}\n\\]\n\n```math\n\\sum_{i=1}^{n} i\n```",
      sanitize,
    );
    expect(mathSources(html)).toEqual([
      "\\frac{a}{b}",
      "\\begin{aligned} a &= b \\\\ c &= d \\end{aligned}",
      "\\sum_{i=1}^{n} i",
    ]);
    expect((html.match(/data-math-display="true"/g) ?? []).length).toBe(3);
  });

  test("keeps prices, shell variables, skill tokens, and citations literal", () => {
    const prose = [
      "It costs $5 and $10.",
      "Budget $5-$10 per seat, or $20,000-$30,000 a year.",
      "Plans are $5/$10 monthly.",
      "Pay $5,$10 now.",
      "Run $browser then $deploy on it.",
      "Set $HOME before running.",
      "Set $HOME,$PATH before running.",
      "Set $HOME, $PATH before running.",
      "Set $HOME,$_PATH before running.",
      "Set $HOME,${PATH} before running.",
      "Set $HOME,$? before running.",
      "Set $HOME,$@ before running.",
      "Set $HOME,$(pwd) before running.",
      "Set $HOME,$PATH before running. Use `$x$` in code.",
      "Pay $1,000,$2,000 now.",
      "As shown in \\[1\\] and \\[2, 3\\].",
      "把$name改成$title，再检查“$user”和“$pass”。変数${name}を${title}に。$user와$pass를 확인",
      "每月100$到200$左右。",
    ];
    for (const text of prose) {
      expect(mathSources(renderMarkdown(text, sanitize)), text).toEqual([]);
    }
  });

  test("leaves code, HTML tags, links, and escapes alone", () => {
    const html = renderMarkdown(
      [
        "Use `$x$` in code.",
        "",
        "\\(a `\\)` b",
        "",
        "```",
        "$x$ \\(y\\)",
        "```",
        "",
        "Escaped \\$x\\$ stays. Escaped \\\\(x\\\\) stays.",
        "",
        'Edit [$x^2$](https://example.com) and [routes/$id.tsx](/r/routes/$id.tsx).',
        "",
        '<span title="$x$">attribute</span>',
      ].join("\n"),
      sanitize,
    );
    expect(mathSources(html)).toEqual([]);
  });

  test("reads CJK formulas without swallowing adjacent names and prices", () => {
    const html = renderMarkdown("共$n$个，速度$v$等于$距离/时间$。每月$5，公式$x+1$", sanitize);
    expect(mathSources(html)).toEqual(["n", "v", "距离/时间", "x+1"]);
  });

  test("keeps escaped dollars and TeX escapes inside math", () => {
    const html = renderMarkdown("Cost $a\\$b$ and \\(\\left(x\\right)\\).", sanitize);
    expect(mathSources(html)).toEqual(["a\\$b", "\\left(x\\right)"]);
  });

  test("keeps table pipes inside one formula cell", () => {
    const html = renderMarkdown(
      "| Name | Value |\n| --- | --- |\n| x | \\(\\frac{1}{|x|}\\) |",
      sanitize,
    );
    expect(mathSources(html)).toEqual(["\\frac{1}{|x|}"]);
    expect((html.match(/<td/g) ?? []).length).toBe(2);
  });

  test("keeps unfinished formulas and unclosed math fences literal", () => {
    for (const text of [
      "Unclosed $x",
      "Unclosed $$x",
      "Unclosed \\(x",
      "Unclosed \\[x",
      "```math\nx^2",
    ]) {
      expect(mathSources(renderMarkdown(text, sanitize)), text).toEqual([]);
    }
  });

  test("reads math inside blockquotes including nested quotes and blank lines", () => {
    const html = renderMarkdown(
      [
        "> Cost is $5 but the formula is $x^2$.",
        ">",
        "> $$a+b$$",
        "",
        "> ```math",
        "> \\sum_{i=1}^{n} i",
        "> ```",
        "",
        ">> \\(y_1\\)",
      ].join("\n"),
      sanitize,
    );
    expect(mathSources(html)).toEqual(["x^2", "a+b", "\\sum_{i=1}^{n} i", "y_1"]);
    expect((html.match(/<blockquote>/g) ?? []).length).toBe(4);
  });

  test("keeps a blockquote intact when math is absent or a fence is unclosed", () => {
    const plain = renderMarkdown("> Quote $5 here\n> still quote", sanitize);
    expect(mathSources(plain)).toEqual([]);
    expect(plain).toContain("<blockquote>");
    expect(plain).toContain("still quote");
    const unclosed = renderMarkdown("> ```math\n> x^2", sanitize);
    expect(mathSources(unclosed)).toEqual([]);
    expect(unclosed).toContain("<blockquote>");
  });

  test("restores table header math in the cell and keeps attribute labels plain", () => {
    const html = renderMarkdown("| $x^2$ | Value |\n| --- | --- |\n| 42 | 7 |", sanitize);
    expect(mathSources(html)).toEqual(["x^2"]);
    const host = document.createElement("div");
    host.innerHTML = html;
    const header = host.querySelector("th");
    expect(header?.querySelector("[data-baton-math]")).not.toBeNull();
    const cells = Array.from(host.querySelectorAll("td"));
    expect(cells[0]?.textContent).toBe("42");
    expect(cells[0]?.querySelector("[data-baton-math]")).toBeNull();
    expect(cells[0]?.getAttribute("data-label")).toBe("x^2");
    expect(html).not.toContain('data-label="<span');
    host.remove();
  });

  test("keeps ordinary and unclosed fences out of the math scanner", () => {
    expect(mathSources(renderMarkdown("~~~\n$x$ and \\(y\\)\n~~~", sanitize))).toEqual([]);
    expect(mathSources(renderMarkdown("```\n$x$", sanitize))).toEqual([]);
    expect(mathSources(renderMarkdown("~~~text\n$a$\n~~~", sanitize))).toEqual([]);
    const mixed = renderMarkdown(
      "Before $a$\n\n```ts\nconst x = \"$b$\";\n```\n\nAfter $c$",
      sanitize,
    );
    expect(mathSources(mixed)).toEqual(["a", "c"]);
  });

  test("keeps shortcut reference links and their definitions intact", () => {
    const html = renderMarkdown("See [$x$].\n\n[$x$]: https://example.test/", sanitize);
    expect(mathSources(html)).toEqual([]);
    expect(html).toContain('href="https://example.test/"');
    expect(html).toContain(">$x$</a>");
  });

  test("does not let entity-encoded tokens collide with generated placeholders", () => {
    const html = renderMarkdown("$x$ <code>&#xE000;BATONMATH0&#xE001;</code>", sanitize);
    expect(mathSources(html)).toEqual(["x"]);
    const host = document.createElement("div");
    host.innerHTML = html;
    const code = host.querySelector("code");
    expect(code?.querySelector("[data-baton-math]")).toBeNull();
    expect(code?.textContent).toBe("\uE000BATONMATH0\uE001");
    host.remove();
    const prose = renderMarkdown("&#xE000;BATONMATH0&#xE001; and $y$", sanitize);
    expect(mathSources(prose)).toEqual(["y"]);
  });

  test("bounds link scanning on a long run of unmatched brackets", () => {
    const prepared = prepareMarkdownMath(`${"[".repeat(65536)}$x$`);
    expect(prepared.expressions.map((expression) => expression.tex)).toEqual(["x"]);
  });

  test("strips model-authored math markers while keeping generated ones", () => {
    const spoofed = renderMarkdown(
      '<span class="md-math" data-baton-math="0" data-math-source="x">fake</span>',
      sanitize,
    );
    expect(spoofed).not.toContain("data-baton-math");
    expect(spoofed).not.toContain("data-math-source");
    const generated = renderMarkdown("$x$", sanitize);
    expect(generated).toContain('data-baton-math="0"');
    expect(generated).toContain('data-math-source="x"');
  });
});

describe("markdown prose math typesetting", () => {
  test("loads only when math exists and marks the display mode", async () => {
    let loads = 0;
    const plain = fixture("Plain prose with no formulas.");
    expect(
      await typesetMathInElement(plain, async () => {
        loads += 1;
        return fakeRenderer([], []);
      }),
    ).toBe(0);
    expect(loads).toBe(0);

    const calls: string[] = [];
    const modes: boolean[] = [];
    const host = fixture("Inline $x^2$ then $$a+b$$ and $\\bad{x}$.");
    const count = await typesetMathInElement(host, async () => {
      loads += 1;
      return fakeRenderer(calls, modes);
    });
    expect(loads).toBe(1);
    expect(count).toBe(2);
    expect(calls).toEqual(["x^2", "a+b", "\\bad{x}"]);
    expect(modes).toEqual([false, true, false]);
    const spans = Array.from(host.querySelectorAll<HTMLElement>("[data-baton-math]"));
    expect(spans[0]?.dataset.mathTypeset).toBe("true");
    expect(spans[0]?.querySelector(".katex")).not.toBeNull();
    expect(spans[1]?.dataset.mathTypeset).toBe("true");
    expect(spans[1]?.classList.contains("md-math--display")).toBe(true);
    expect(spans[2]?.dataset.mathTypeset).toBe("invalid");
    expect(spans[2]?.textContent).toBe("\\bad{x}");
    host.remove();
  });

  test("renders real KaTeX HTML and MathML and keeps invalid TeX readable", async () => {
    const host = fixture("Good $E=mc^2$ and bad $\\notacommand{x}$.");
    const count = await typesetMathInElement(host, async () => katex);
    expect(count).toBe(1);
    const spans = Array.from(host.querySelectorAll<HTMLElement>("[data-baton-math]"));
    expect(spans[0]?.querySelector(".katex")).not.toBeNull();
    expect(spans[0]?.querySelector(".katex-html")).not.toBeNull();
    expect(spans[0]?.querySelector(".katex-mathml math")).not.toBeNull();
    expect(spans[0]?.querySelector("msup")).not.toBeNull();
    expect(spans[1]?.dataset.mathTypeset).toBe("invalid");
    expect(spans[1]?.textContent).toBe("\\notacommand{x}");
    host.remove();
  });

  test("caches rendered HTML across elements and retries a failed KaTeX load", async () => {
    const calls: string[] = [];
    const first = fixture("$cached\\_formula\\_one$");
    const second = fixture("$cached\\_formula\\_one$");
    let loads = 0;
    const loader = async () => {
      loads += 1;
      return fakeRenderer(calls, []);
    };
    await typesetMathInElement(first, loader);
    await typesetMathInElement(second, loader);
    expect(loads).toBe(2);
    expect(calls).toEqual(["cached\\_formula\\_one"]);
    first.remove();
    second.remove();

    const retryHost = fixture("$retry\\_formula$");
    let attempts = 0;
    expect(
      await typesetMathInElement(retryHost, async () => {
        attempts += 1;
        throw new Error("katex chunk unavailable");
      }),
    ).toBe(0);
    expect(retryHost.querySelector("[data-math-typeset]")).toBeNull();
    expect(
      await typesetMathInElement(retryHost, async () => {
        attempts += 1;
        return fakeRenderer([], []);
      }),
    ).toBe(1);
    expect(attempts).toBe(2);
    retryHost.remove();
  });

  test("never emits links, images, or html classes for untrusted TeX", async () => {
    const host = fixture(
      "Try $\\href{javascript:alert(1)}{x}$, $\\includegraphics{x.png}$, and $\\notacommand{y}$.",
    );
    const count = await typesetMathInElement(host, async () => katex);
    expect(count).toBe(2);
    const spans = Array.from(host.querySelectorAll<HTMLElement>("[data-baton-math]"));
    expect(spans[0]?.dataset.mathTypeset).toBe("true");
    expect(spans[1]?.dataset.mathTypeset).toBe("true");
    expect(spans[2]?.dataset.mathTypeset).toBe("invalid");
    expect(spans[2]?.textContent).toBe("\\notacommand{y}");
    for (const span of spans.slice(0, 2)) {
      expect(span.querySelector("a")).toBeNull();
      expect(span.querySelector("img")).toBeNull();
      expect(span.querySelector("[href]")).toBeNull();
      expect(span.querySelector("[src]")).toBeNull();
    }
    host.remove();
  });

  test("keeps KaTeX's radical and cancel SVG inside the math allowlist", async () => {
    const host = fixture("Root $\\sqrt{x}$ and $\\cancel{y}$.");
    const count = await typesetMathInElement(host, async () => katex);
    expect(count).toBe(2);
    const spans = Array.from(host.querySelectorAll<HTMLElement>("[data-baton-math]"));
    const radical = spans[0]?.querySelector("svg");
    const cancel = spans[1]?.querySelector("svg");
    expect(radical?.querySelector("path")).not.toBeNull();
    expect(radical?.getAttribute("viewBox")).toBeTruthy();
    expect(cancel?.querySelector("line")).not.toBeNull();
    for (const span of spans) {
      expect(span.querySelector("script")).toBeNull();
      expect(span.querySelector("[href]")).toBeNull();
      expect(span.querySelector("[src]")).toBeNull();
    }
    host.remove();
  });

  test("sanitizes KaTeX output and uses bounded KaTeX settings", () => {
    expect(MARKDOWN_MATH_KATEX_SETTINGS).toEqual({
      trust: false,
      maxSize: 20,
      maxExpand: 1000,
      strict: "ignore",
    });
    const clean = sanitizeMathHtml(
      '<span class="katex"><img src="x" onerror="alert(1)"><a href="javascript:alert(1)">link</a><math><mi onclick="alert(1)">x</mi><annotation encoding="application/x-tex"><script>alert(1)</script></annotation></math></span>',
    );
    expect(clean).not.toContain("<img");
    expect(clean).not.toContain("<a ");
    expect(clean).not.toContain("onclick");
    expect(clean).not.toContain("<script");
    expect(clean).not.toContain("javascript:");
    expect(clean).toContain("<math");
    expect(clean).toContain("<mi>x</mi>");
    const svg = sanitizeMathHtml(
      '<span class="katex"><svg viewBox="0 0 10 10" onload="alert(1)"><path d="M0 0"/><script>alert(1)</script><a href="javascript:alert(1)">x</a></svg></span>',
    );
    expect(svg).toContain('<svg viewBox="0 0 10 10">');
    expect(svg).toContain('<path d="M0 0">');
    expect(svg).not.toContain("onload");
    expect(svg).not.toContain("<script");
    expect(svg).not.toContain("<a ");
    expect(svg).not.toContain("href");
  });
});
