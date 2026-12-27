# Extension Mermaid diagrams

## Sub-features

- `extension/src/workspace/mermaidModel.ts` holds the diagram bounds and the renderer wrapper. `MERMAID_MAX_SOURCE_CHARS` caps one diagram at 50,000 characters, `MERMAID_MAX_EDGES` caps edges at 500, and `MERMAID_LIMIT` caps the renderer at 100,000 units. `mermaidSourceProblem` rejects empty and oversized sources before any chunk loads, and `mermaidErrorMessage` turns thrown values into one readable line.
- `sanitizeMermaidSvg` runs every SVG through DOMPurify with the SVG profile, forbids `a`, `image`, `foreignObject`, and `style`, and strips `href`, `xlink:href`, `src`, and `srcset`, so a diagram cannot navigate, fetch remote content, or run script.
- `createMermaidEngine` lazily imports `pele/lazy` once, detects the diagram type with `pele.detectType`, loads each type once through `pele.load(type)` and retries a failed module or type load on the next attempt. `mount` forwards `links: false`, `images: false`, `zoom: false`, `autoDirection: false`, the two font families, the edge and size limits, and the sanitizer, and calls `forgetTextWidths()` every 500 draws.
- `extension/src/workspace/MermaidBlock.tsx` renders `figure.rich-block.rich-block--mermaid[data-rich-block="mermaid"]` with `data-mermaid-state` (`loading`, `ready`, or `error`), a `Mermaid` label, the detected type title, and a Show code / Show diagram button (`data-action="toggle-mermaid-code"`). The canvas is `[data-mermaid-diagram]` with `data-mermaid-type`. It clears the previous SVG when the source changes so a stale diagram never sits behind the loading line, resets to the loading state when the diagram returns from the source view, hides the canvas on error, shows `Rendering diagram...` while drawing, and on error shows `[data-mermaid-error]` with the reason and the full source.
- `extension/src/workspace/richBlocks.ts` adds `mermaid` to `RichBlockKind` and `MermaidSegment`. A fenced `mermaid` block is kept whole for any non-empty source, while `chart` and `ui` still require valid JSON. `richBlockCodeLabel` returns the block kind.
- `extension/src/workspace/RichBlock.tsx` dispatches a `mermaid` segment to `MermaidBlock`.
- `extension/src/workspace/styles.css` adds `.rich-block--mermaid` and maps the `--pele-*` variables onto the Baton tokens (`--surface`, `--canvas-text`, `--muted`, `--chart-1` to `--chart-8`), with canvas sizing and loading and error styles.
- `scripts/demo_fake_codex.py` answers `mermaid sample` with a flowchart, a sequence diagram, and a broken `not a diagram` fence.

## How to get to it (user POV)

Ask the harness for a diagram in a `mermaid` code fence, or send `mermaid sample` to the fake harness. The flowchart and sequence diagram draw inline in the transcript as theme-aware SVG with a header that names the type. Show code swaps a diagram for its source, and Show diagram draws it again. A diagram Baton cannot parse shows its reason and its source in place, without a blank box or a broken layout.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e sends `mermaid sample` (after `extension/tests/mermaidModel.test.ts` and `extension/tests/mermaid-block-dom.test.tsx`). It asserts 3 Mermaid blocks, waits for the flowchart SVG with `.pele-node >= 3` and the labels `Prompt`, `Harness`, and `Thread`, toggles Show code and checks the `A[Prompt] --> B{Harness}` source, toggles back and waits for the SVG, checks the sequence diagram with `.pele-message >= 3` and `Stream reply`, and checks the broken block shows `not a diagram` and `cannot draw` with no SVG. `BATON_E2E_MERMAID_SCREENSHOT` captures both diagrams at 1448x1018.

## Gotchas

- `pele` is the same renderer both T3 Code and Orca use, and it ships with no `eval`, no `new Function`, and no WebAssembly, so the lazy chunks fit the MV3 content security policy. `pele/lazy` splits diagram types into separate chunks, so a thread without Mermaid pays nothing at startup.
- The sanitizer runs inside `pele` after the SVG is built. Removing `<style>` means the diagram relies on the `--pele-*` CSS variables mapped in `styles.css`, not on renderer-authored style blocks.
- A diagram is untrusted model output: source is capped, edges and size are capped, links and images are off, and the result passes DOMPurify before it reaches the page. The diagram is data, not instruction.
- Show code unmounts the canvas and destroys the renderer; Show diagram mounts a fresh canvas and draws again. A source change clears the old SVG before the new render begins.
- Error state hides the canvas and shows the source, so a broken fence stays readable and never breaks the rest of the transcript.
- Mermaid math labels (KaTeX) and a full-size expanded diagram viewer are not in this slice; they are recorded as gaps in the parity ledger and the design doc.
