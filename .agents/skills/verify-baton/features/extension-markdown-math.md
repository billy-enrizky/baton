# Extension Markdown prose math

## Sub-features

- `extension/src/workspace/markdownMath.ts` scans Markdown prose before Marked runs so a formula that contains a table pipe stays one cell. It reads `$...$`, `$$...$$`, `\(...\)`, `\[...\]`, and fenced `math` blocks; skips code spans, fenced code (backtick and tilde, closed or unclosed), HTML tags, links, images, and shortcut reference labels that match a definition line, and keeps escaped delimiters literal. Lookahead scans draw from separate link and delimiter budgets so a long run of unmatched `[` or `$` cannot go quadratic. It keeps prices (`$5 and $10`, `$5-$10`, `$5/$10`), shell variables (`$HOME`, `$PATH`, `$(pwd)`, `${PATH}`), skill tokens (`$deploy`), and `\[1\]` citations as text. `MARKDOWN_MATH_MAX_EXPRESSIONS` caps 64 formulas and `MARKDOWN_MATH_MAX_SOURCE_CHARS` caps one formula at 4,000 characters. `mayContainMath` skips the whole scan when nothing looks like math. Blockquotes recurse at any depth: `> $$...$$`, `>`, nested `>>`, and quoted `math` fences all parse, and the quote marker stays in place.
- `prepareMarkdownMath` replaces each formula with a private-use placeholder token and bumps the prefix whenever the raw or entity-decoded source already contains it, so a model-authored token cannot collide with a generated one. `restoreMarkdownMath` walks the sanitized HTML and swaps tokens only in text segments, never inside a tag; a token that lands in an attribute (the table `data-label`) is restored as escaped plain TeX instead of span markup. Text inside `code`, `pre`, `kbd`, `samp`, and `textarea` is left alone. Each placeholder is `<span class="md-math" data-baton-math="N" data-math-source="...">` with the escaped TeX as readable fallback; display formulas add `md-math--display`, `data-math-display="true"`, `role="group"`, `tabindex="0"`, and `aria-label="Scroll display equation"` so a wide equation scrolls and takes keyboard focus.
- `extension/src/workspace/sanitize.ts` keeps the prose pass from accepting model-authored `data-baton-math`, `data-math-source`, `data-math-display`, and `data-math-typeset` attributes. `sanitizeMathHtml` is a second pass for KaTeX output only: HTML and MathML profiles, allows `semantics`, `annotation`, and KaTeX's own `svg`, `path`, and `line` elements with only `xmlns`, `width`, `height`, `viewBox`, `preserveAspectRatio`, `d`, `x1`, `y1`, `x2`, `y2`, and `stroke-width`, forbids `style`, `script`, `img`, `image`, `a`, `iframe`, and forms, and strips `href`, `xlink:href`, `src`, and `srcset`. The SVG allowlist is what keeps the radical sign and vinculum of `\sqrt`, stretchy wide accents, and `\cancel` lines.
- `extension/src/workspace/mathTypeset.ts` lazily imports `katex` 0.18.2 only when a `[data-baton-math]` element exists, retries a failed import on the next call, and renders with `trust: false`, `maxSize: 20`, `maxExpand: 1000`, `strict: "ignore"`, `displayMode` from the element, and `throwOnError: true`. It sanitizes each rendered string through `sanitizeMathHtml`, marks success with `data-math-typeset="true"` and `md-math--typeset`, and marks unsupported TeX with `data-math-typeset="invalid"` and `md-math--invalid` while leaving the source text readable. The cache holds 512 entries and 1,000,000 characters, and one call typesets at most 64 elements.
- `extension/src/workspace/markdown.ts` runs `prepareMarkdownMath`, Marked, the prose sanitizer, and `restoreMarkdownMath`. `extension/src/workspace/MessageBody.tsx` calls `typesetMathInElement` in an effect for settled messages and keeps live streaming plain text. `extension/src/workspace/FileViewer.tsx` typesets Markdown file previews the same way. `extension/src/workspace/main.tsx` imports `katex/dist/katex.min.css`, so KaTeX CSS and its font files ship in `dist/assets` under the MV3 content security policy while the KaTeX script stays a lazy chunk.
- `extension/src/workspace/styles.css` adds `.md-math`, the display scroll wrapper, the focus ring, KaTeX display spacing, and the invalid source style.
- `scripts/demo_fake_codex.py` answers `math sample` with `$E=mc^2$`, `\(y_1\)`, display `$$...$$`, `\[...\]`, a `math` fence, prices, shell variables, code, and an invalid formula.

## How to get to it (user POV)

Ask the harness for math in a reply or in a Markdown file, or send `math sample` to the fake harness. Inline formulas render inline, display formulas sit on their own line and scroll horizontally when they are wider than the transcript, and a `math` fence renders as a display formula instead of a highlighted code block. A formula whose TeX KaTeX cannot read shows its source text instead of a blank box. A thread with no math never loads the KaTeX script.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e sends `math sample` (after `extension/tests/markdownMath.test.ts` and `extension/tests/message-body-dom.test.tsx`). It waits for the assistant article to gain 6 `[data-baton-math]` spans with 5 typeset and 1 invalid, asserts 3 display wrappers with `overflow-x: auto` and the keyboard attributes, 5 `.katex`, `.katex-html`, and `.katex-mathml math` nodes with `msup`, `mfrac`, and `munderover`, at least 1 KaTeX `svg path` from the `\sqrt`, the computed `KaTeX_Main` font family and hidden MathML overflow, no math inside `code`, the intact `$x$` code text, and the preserved `$5 and $10` and `$HOME,$PATH` text. `BATON_E2E_MARKDOWN_MATH_SCREENSHOT` captures the viewport after scrolling the article into view as `<path>.png` and a second viewport screenshot with the first display equation centered as `<path>-display.png`, both at 1448x1018.

## Gotchas

- The scan runs before Marked on purpose: a `|` inside `\(\frac{1}{|x|}\)` would otherwise split a table cell.
- Single-dollar scanning stops at a backtick so a shell line such as `$HOME, $PATH` followed by `` `$x$` `` reads the code span, not a formula spanning the prose.
- Quote markers are stripped before the quote body is scanned and put back on emit, so `> $$...$$`, a blank `>` line, and `>>` nesting all survive; a quoted block ends at a line that does not start with the same quote depth.
- Model-authored math markers are stripped in the prose pass, and KaTeX output is sanitized again after rendering. `trust: false` turns `\href`, `\htmlClass`, and `\includegraphics` into red error text with no link, class, or image; a command KaTeX cannot parse keeps its readable source. The math sanitizer must allow KaTeX's `svg`, `path`, and `line` or `\sqrt`, wide accents, and `\cancel` lose their strokes.
- A table header formula is copied into each body cell's `data-label` attribute by the table renderer, so token restoration replaces attribute occurrences with plain TeX (`x^2`), not span markup; a global string replace would break out of the attribute and turn the header formula into the cell content.
- KaTeX runs with `throwOnError: true`, so `typesetMathInElement` catches parsing errors per formula instead of rendering a KaTeX error box.
- The KaTeX script is lazy (about 260 KB) but the CSS and 60 font files ship in the package because MV3 pages cannot load remote CSS or fonts; this grows the pack from about 755 KB to 1.6 MB.
- Live streaming bodies stay plain text until the turn settles, so a half-typed `$...$` never flashes into a formula mid-stream.
