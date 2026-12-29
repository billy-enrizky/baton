# Extension Codex-style output and copy controls

## Sub-features

- `extension/src/workspace/MessageBody.tsx` wraps each rendered fenced code block in a DOM-owned block (`data-code-block`) with a header (`code-block__header`), a language label (`code-block__language`, using the fence language or `text`), and a keyboard-reachable Copy control (`data-copy-code`, `code-block__copy`). The Copy control writes the code to the clipboard and reports `Copied`, then resets to `Copy`, or reports `Copy failed`.
- Each assistant message header carries a native Copy control (`data-action="copy-message"`) that copies the full message text and reports `Copied` or `Copy failed`.
- `extension/src/workspace/sanitize.ts` strips model-authored `data-copy-code` and `data-code-block` attributes so a forged control inside model HTML stays inert.
- Rich fenced blocks layer on the same rendering path: `chart` and `ui` JSON blocks (charts, checklists, progress, sliders, callouts, buttons), Mermaid diagrams with zoom and expand, prose math through KaTeX, task checkboxes, GitHub alert callouts, and nested list markers. See `extension-rich-transcript.md`, `extension-mermaid-diagrams.md`, and `extension-markdown-math.md`.
- Assistant messages render Markdown headings, bold, italics, inline code, links, tables with row and column headers, nested bullets and ordered numbers, blockquotes, and fenced code with syntax highlighting. Long assistant and tool text starts collapsed at 480px behind a Show more row; user prompts and live streams stay open.

## How to get to it (user POV)

Send a prompt that answers with a fenced code block or Markdown. The reply renders formatted output. Click Copy on a code block header or Copy on the assistant message header; the control confirms `Copied` or reports `Copy failed`.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e Codex-style output block finds the fenced reply's `data-code-block`, checks the language header, clicks `[data-copy-code]` and reads the clipboard, presses Enter on the Copy control after refocusing, proves a forged model-authored copy control has no `data-copy-code`, clicks the assistant message Copy control and checks the clipboard, and forces a clipboard rejection to check `Copy failed` on both controls. `extension/tests/markdown.test.ts` `the sanitizer removes model-authored copy controls` covers the sanitizer.

## Gotchas

- Copy controls are added after sanitization; model-authored attributes are stripped and must stay inert.
- Clipboard writes can reject in headless Chrome; the e2e covers both the success and failure paths.
- The message Copy copies the full message text, not only the visible prose.
- Code block headers and Copy labels must not shift layout or steal focus.
- Long assistant and tool text collapses at 480px by default; the Show more row is the only way to expand it.

## Proof

- `extension/tests/markdown.test.ts`, `extension/tests/message-body-dom.test.tsx`, `extension/tests/table-render.test.tsx`, `extension/tests/richBlocks.test.ts`, `extension/tests/mermaid-block-dom.test.tsx`.
- Packed Chrome e2e Codex-style output block.
