# Extension rich transcript rendering and tab activity

## Sub-features

- `extension/src/workspace/richBlocks.ts` splits an assistant message into Markdown runs and rich fences. `richBlockKind` recognizes `chart` (`baton-chart`) and `ui` (`baton-ui`, `interactive`) inside ordinary triple-fence code blocks at up to three spaces of indent. `splitRichBlocks` is a line scanner, so a fence inside a blockquote or a code block stays Markdown. An unclosed valid fence still renders as a rich block, and invalid JSON falls back to the normal highlighted code block.
- `extension/src/workspace/chartModel.ts` parses a declarative JSON chart (`parseChartSpec`) and builds pure SVG geometry (`buildChartGeometry`) for `bar`, stacked `bar`, `line`, `area`, `pie`, and `donut`: up to 24 categories, 8 series, 8 palette colors, nice ticks (`niceTicks`), `chartSummary`, and `chartTableRows` for the Data table. The model never executes model-authored code, which the MV3 content security policy forbids.
- `extension/src/workspace/ChartBlock.tsx` renders `data-rich-block="chart"` with a header, a Show code / Show chart toggle (`data-action="toggle-rich-code"`), a legend with per-series `aria-pressed` buttons (`data-chart-legend`), an inline `svg.chart__svg` whose marks carry `data-chart-mark`, a fixed-height readout (`data-chart-readout`) that follows hover, focus, and click, and a `details.chart__data` table with a Category column plus one column per series. Legend toggles hide a series and redraw the geometry.
- `extension/src/workspace/uiModel.ts` parses a declarative `ui` card (`parseUiSpec`) with at most 6 blocks and 20 items per block: `stats`, `checklist`, `progress` (multi-color stacked bar), `slider` with labelled stops (`sliderLabelAt`, `sliderValueText`), `callout` (info, tip, warning, danger), and `buttons`. A button carries exactly one safe action: `prompt` (insert into the composer), `url` (http or https only, opened through the tab action broker), or `copy` (clipboard).
- `extension/src/workspace/RichUiBlock.tsx` renders `data-rich-block="ui"` with native controls: stat cards with color swatches, checklist rows with a live `N of M done` count (`data-rich-checklist-count`), a segmented progress bar and percent legend, a range input (`data-rich-slider`) that updates its readout (`data-rich-slider-value`) for both `input` and `change`, a tonal callout card, action buttons (`data-rich-action="prompt"`, `"url"`, `"copy"`), and a `data-rich-notice` status line.
- `extension/src/workspace/RichBlock.tsx` dispatches a validated segment to `ChartBlock` or `RichUiBlock` and forwards the `onUsePrompt` and `onOpenUrl` handlers.
- `extension/src/workspace/markdown.ts` adds a `listitem` renderer with `md-task-item`, a `checkbox` renderer that emits a span (`role="checkbox"`, `tabindex="0"`, `data-md-task`) instead of a model-authored input, and a `blockquote` renderer that turns `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, and `[!CAUTION]` into a `data-callout` card.
- `extension/src/workspace/MessageBody.tsx` renders the split segments as `.message-body__prose` HTML plus `RichBlock` components, wraps code blocks only inside prose, and toggles `[data-md-task]` by click and by Enter or Space with the `md-task--done` class on the row. Live streaming text stays a plain `pre`.
- `extension/src/workspace/tabActivity.ts` is a bounded session receipt of tabs Baton opened through the broker: `createTabActivity`, `rememberTabActivity` (newest first, cap 6, one row per tab), `applyTabUpdate` (title, url, origin, window, Loading or Loaded), `markTabClosed`, `tabActivityLabel`, `tabActivityStatusLabel`, and `parseStoredTabActivity` (drops malformed stored records). It is a view of Chrome tab state, not a second action log.
- `extension/src/workspace/App.tsx` wires the transcript handlers (`usePromptFromMessage`, `openUrlFromMessage`, `switchToActivityTab`), records tabs opened from the Browser rail, search, new tab, duplicate, and rich buttons (`rememberOpenedTab`), persists the strip in `chrome.storage.session` under `batonTabActivity`, follows `chrome.tabs.onUpdated` and `onRemoved`, and renders the `data-tab-activity` strip under the transcript with title, origin, status, Switch, and Clear.
- `extension/src/workspace/styles.css` adds the `--chart-1` to `--chart-8` tokens (light and dark through `light-dark`), rich block, chart, UI card, callout, nested list, task box, and tab activity styles, with narrow-window and reduced-motion rules.
- `scripts/demo_fake_codex.py` answers `chart sample` with nested bullets, a nested numbered list, a GitHub note callout, a two-series bar chart, and a 6-block ui card whose URL button reads `BATON_DEMO_TAB_URL`.

## How to get to it (user POV)

Ask the harness for a chart or an interactive card, or send `chart sample` to the fake harness. The reply renders headings, nested bullets and numbers, task checkboxes you can click or toggle with the keyboard, a callout card, a chart with a clickable legend, a hover and focus readout, a Data table disclosure, and Show code, plus the ui card's stats, progress, checklist, slider, callout, and buttons. Clicking a prompt button fills the composer, clicking a URL button opens the tab through the broker and adds a Browser tabs row under the transcript, and the row shows Loading, Loaded, or Closed with a Switch action and a Clear control.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e sends `chart sample` (after the unit tests in `extension/tests/richBlocks.test.ts`, `chartModel.test.ts`, `uiModel.test.ts`, `tabActivity.test.ts`, and the rich controls in `message-body-dom.test.tsx`). It asserts the note callout body, nested bullet and numbered rows, 8 bars across 4 categories and 2 series, legend hide and show (8 to 4 and back), the hint and Jan Sunrise 7.6 h readout on hover, the 4-row Data table, the Show code toggle swapping the SVG for the JSON source, stats and progress counts, checklist 0 to 1 of 2 done, the slider readout moving from January 1 to June 21 with matching `aria-valuetext`, the prompt button filling the composer, the URL button opening the fixture tab with the broker record carrying `Open from message`, the Browser tabs row reaching Loaded with the title and origin, the row turning Closed with Switch disabled after the tab is removed, and Clear detaching the strip. `BATON_E2E_CHART_SCREENSHOT` captures the chart and ui card at 1448x1018.

## Gotchas

- MV3 forbids `eval` and remote code, so the extension renders declarative JSON only; it never runs model-authored JavaScript. Invalid JSON, an unsupported type, or an empty series list falls back to a highlighted code block.
- The sanitizer in `extension/src/workspace/sanitize.ts` strips model-authored `input`, `button`, `svg`, and `img`. Task boxes are generated spans toggled by delegated listeners in `MessageBody`, and charts and UI cards are React components outside the sanitized HTML.
- A range input in a jsdom test does not fire React's `onChange` from a plain `input` event. `RichUiBlock` listens to both `onInput` and `onChange`, and the DOM test uses the native value setter plus an input event.
- Legend toggles, series visibility, checklist state, and slider position live in component state and reset when the message remounts; they are not persisted to the host.
- The Browser tabs strip is capped at 6 rows, stores one row per tab id, persists in `chrome.storage.session`, and is shown under every thread while entries exist. It shows tabs Baton opened; it does not list every tab in the profile.
- Closing the tab in the e2e happens through `chrome.tabs.remove` in the test context to exercise `onRemoved` and keep the fixture URL free for the later tab broker block.
- UI copy avoids em dashes. Buttons and controls carry an `aria-label` or visible label, and motion stops under `prefers-reduced-motion`.
