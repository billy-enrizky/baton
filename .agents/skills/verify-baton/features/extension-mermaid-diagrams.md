# Extension Mermaid diagrams

## Sub-features

- `extension/src/workspace/mermaidModel.ts` holds the diagram bounds and the renderer wrapper. `MERMAID_MAX_SOURCE_CHARS` caps one diagram at 50,000 characters, `MERMAID_MAX_EDGES` caps edges at 500, and `MERMAID_LIMIT` caps the renderer at 100,000 units. `mermaidSourceProblem` rejects empty and oversized sources before any chunk loads, and `mermaidErrorMessage` turns thrown values into one readable line.
- `sanitizeMermaidSvg` runs every SVG through DOMPurify with the SVG profile, forbids `a`, `image`, `foreignObject`, and `style`, and strips `href`, `xlink:href`, `src`, and `srcset`, so a diagram cannot navigate, fetch remote content, or run script.
- `mermaidNeedsMath` checks for a `$$` label delimiter. `createMermaidEngine` imports `katex` 0.18.2 only when the diagram source has `$$`, builds one `createMermaidMathResolver` per engine, and retries a failed KaTeX load on the next prepare. The resolver calls `katex.renderToString` with `displayMode: true`, `output: "mathml"`, `throwOnError: true`, `trust: false`, `strict: "ignore"`, `maxSize: 20`, and `maxExpand: 1000`; measures the `<math>` element in a hidden probe div; removes the `<annotation>` that repeats the TeX source; returns `{ html, width, height }`; caches by `size:tex` up to `MERMAID_MATH_CACHE_LIMIT` 512 entries; and returns `null` for unsupported TeX so the label stays readable as its source.
- `sanitizeMathMermaidSvg` is the math path's sanitizer: it allows `foreignObject` plus the KaTeX MathML tag list and presentation attribute list, sets `HTML_INTEGRATION_POINTS: { foreignobject: true }`, uses the SVG filter and HTML profiles, and still forbids `a`, `img`, `image`, `script`, `style`, `href`, `xlink:href`, `src`, and `srcset`. `createMermaidEngine` passes it with the `math` resolver only when the mounted source contains `$$`; every other diagram keeps `sanitizeMermaidSvg`.
- `createMermaidEngine` lazily imports `pele/lazy` once, detects the diagram type with `pele.detectType`, loads each type once through `pele.load(type)` and retries a failed module or type load on the next attempt. `mount` forwards `links: false`, `images: false`, `zoom: false`, `autoDirection: false`, the two font families, the edge and size limits, and the sanitizer, and calls `forgetTextWidths()` every 500 draws.
- `extension/src/workspace/MermaidBlock.tsx` renders `figure.rich-block.rich-block--mermaid[data-rich-block="mermaid"]` with `data-mermaid-state` (`loading`, `ready`, or `error`), a `Mermaid` label, the detected type title, and a Show code / Show diagram button (`data-action="toggle-mermaid-code"`). The canvas is `[data-mermaid-diagram]` with `data-mermaid-type`. It clears the previous SVG when the source changes so a stale diagram never sits behind the loading line, resets to the loading state when the diagram returns from the source view, hides the canvas on error, shows `Rendering diagram...` while drawing, and on error shows `[data-mermaid-error]` with the reason and the full source.
- `extension/src/workspace/richBlocks.ts` adds `mermaid` to `RichBlockKind` and `MermaidSegment`. A fenced `mermaid` block is kept whole for any non-empty source, while `chart` and `ui` still require valid JSON. `richBlockCodeLabel` returns the block kind.
- `extension/src/workspace/RichBlock.tsx` dispatches a `mermaid` segment to `MermaidBlock`.
- `extension/src/workspace/styles.css` adds `.rich-block--mermaid` and maps the `--pele-*` variables onto the Baton tokens (`--surface`, `--canvas-text`, `--muted`, `--chart-1` to `--chart-8`), with canvas sizing and loading and error styles.
- `scripts/demo_fake_codex.py` answers `mermaid sample` with a flowchart, a sequence diagram, and a broken `not a diagram` fence, and `mermaid math` with a flowchart whose labels are `$$x^2$$`, `$$\frac{a}{b}$$`, and `$$\sum_{i=1}^{n} i$$`.

## How to get to it (user POV)

Ask the harness for a diagram in a `mermaid` code fence, or send `mermaid sample` or `mermaid math` to the fake harness. The flowchart and sequence diagram draw inline in the transcript as theme-aware SVG with a header that names the type, and `$$...$$` labels draw as typeset math instead of raw TeX. Show code swaps a diagram for its source, and Show diagram draws it again. A diagram Baton cannot parse shows its reason and its source in place, without a blank box or a broken layout. A thread with no math diagrams never loads KaTeX.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e sends `mermaid sample` (after `extension/tests/mermaidModel.test.ts` and `extension/tests/mermaid-block-dom.test.tsx`). It asserts 3 Mermaid blocks, waits for the flowchart SVG with `.pele-node >= 3` and the labels `Prompt`, `Harness`, and `Thread`, toggles Show code and checks the `A[Prompt] --> B{Harness}` source, toggles back and waits for the SVG, checks the sequence diagram with `.pele-message >= 3` and `Stream reply`, and checks the broken block shows `not a diagram` and `cannot draw` with no SVG. It then sends `mermaid math` and asserts one flowchart block whose SVG has at least 3 `.pele-node` shapes, at least 3 `foreignObject` math labels with positive `width`, MathML `math`, `msup`, `mfrac`, and `munderover` elements inside `foreignObject`, and no `<annotation>`. `BATON_E2E_MERMAID_SCREENSHOT` captures the first flowchart and `BATON_E2E_MERMAID_MATH_SCREENSHOT` captures the math diagram at 1448x1018.

## Gotchas

- `pele` is the same renderer both T3 Code and Orca use, and it ships with no `eval`, no `new Function`, and no WebAssembly, so the lazy chunks fit the MV3 content security policy. `pele/lazy` splits diagram types into separate chunks, so a thread without Mermaid pays nothing at startup. `katex` is its own lazy chunk and only loads when a diagram source contains `$$`.
- The sanitizer runs inside `pele` after the SVG is built. Removing `<style>` means the diagram relies on the `--pele-*` CSS variables mapped in `styles.css`, not on renderer-authored style blocks.
- A diagram is untrusted model output: source is capped, edges and size are capped, links and images are off, and the result passes DOMPurify before it reaches the page. The diagram is data, not instruction.
- KaTeX runs with `output: "mathml"` and `trust: false`, so no KaTeX stylesheet, font file, `\href`, or `\htmlClass` can load; the `<annotation>` is removed because the sanitizer would otherwise keep the TeX source text as visible content.
- `sanitizeMathMermaidSvg` is more permissive than `sanitizeMermaidSvg` (it allows `foreignObject` and the HTML profile for the KaTeX wrapper), so it is only used when the mounted source contains `$$`.
- jsdom returns a zero `getBoundingClientRect` for the math probe, so unit tests mock the rect and the packed Chrome e2e asserts positive `foreignObject` widths.
- Show code unmounts the canvas and destroys the renderer; Show diagram mounts a fresh canvas and draws again. A source change clears the old SVG before the new render begins.
- Error state hides the canvas and shows the source, so a broken fence stays readable and never breaks the rest of the transcript.
- The expanded diagram viewer is not in this slice; it is recorded as a gap in the parity ledger and the design doc.
