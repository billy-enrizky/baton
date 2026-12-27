# Tool call groups

## Sub-features

- A turn's consecutive `tool` rows read as one collapsed group row, the Codex app's `17 tool calls, Terminal, /bin/zsh -c "..."` line. The row shows a chevron, a bold call count (`3 tool calls`), a muted tool label (`shell` reads as `Terminal`, other harness names stay as they are), a one-line whitespace-collapsed preview of the first call's detail, a `N failed` badge when any call failed, and an outlined `Ctrl+T` hint chip. `extension/src/workspace/ToolGroupRow.tsx` renders it.
- `extension/src/workspace/toolGroupModel.ts` parses the stored row text `"<marker> <tool> <detail>"`: `✓` done, `✗` failed, `⊘` declined, `■` stopped, and a legacy markerless row reads as stopped (`•`). `groupToolMessages` groups consecutive `tool` messages of the same turn; an assistant, reasoning, user, subagent, or live row ends the run. `toolGroupSummary` returns the count label, first tool display name, preview, and failed count.
- Each call inside an open group is itself collapsed as `> ✓ Terminal /bin/zsh -c "..."`: chevron, colored status marker, bold tool name, and a mono preview. Clicking a call opens a rounded detail box that keeps the stored detail verbatim and wraps long lines (`white-space: pre-wrap`, `overflow-wrap: anywhere`), with `Completed`, `Failed`, `Declined`, or `Stopped` at the right of its header line.
- `extension/src/workspace/App.tsx` holds `toolGroupsExpanded` (default false) and `toolGroupOverrides`. Clicking a group toggles that group; `Ctrl+T`, or `Cmd+T` where the browser passes it through to the page, and `Alt+Shift+T` toggle every group and clear per-group overrides; the transcript `find` filter forces groups open so matches inside a call stay visible. `Alt+T` still toggles the terminal because it ignores Shift. Settings lists the chord under Keyboard shortcuts.
- Styling lives in `extension/src/workspace/styles.css` (`.tool-group*`, `.tool-call*`): 12px muted trigger rows, a 11.5px mono preview with ellipsis, a subtle hover background on an expanded chevron, status colors on the existing `--diff-add`, `--diff-del`, amber, and muted tokens, and a `prefers-reduced-motion` block that drops the transitions.

## How to get to it (user POV)

Run a Codex turn that executes commands. The transcript shows one collapsed `N tool calls, Terminal, <first command>` row with a `Ctrl+T` chip. Click it or press `Ctrl+T` / `Alt+Shift+T`: the group opens into one collapsed line per call, and the status markers show which calls failed. Click a call to open its wrapped detail box and read the full command. Click again to collapse the call or the group.

## Driving it in real Chrome

```sh
cd extension
bun run test -- toolGroup
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The e2e sends `tool sample` to the fake Codex app server, which emits three `commandExecution` items (two success, one exit 101). It asserts the group starts collapsed with `3 tool calls`, `Terminal`, `pwd && printf`, `1 failed`, and a `Ctrl+T` hint but no body; opens the group and asserts three collapsed calls with `done` and `failed` statuses; opens the first call and asserts `Completed`, `aria-expanded=true`, computed `white-space: pre-wrap`, and the full detail; opens the failed call and asserts `Failed` and its error text; then presses `Control+t` and `Alt+Shift+T` and asserts every group toggles open and closed. `BATON_E2E_TOOL_GROUP_COLLAPSED_SCREENSHOT`, `BATON_E2E_TOOL_GROUP_OPEN_SCREENSHOT`, and `BATON_E2E_TOOL_GROUP_CALL_SCREENSHOT` capture the three states.

## Gotchas

- Grouping is per turn: any non-tool transcript row breaks the run, so a thought between two calls produces two groups.
- `Ctrl+T` and `Cmd+T` are browser-reserved in normal Chrome tab use. The page handles the event when Chrome delivers it (proved by the e2e), and `Alt+Shift+T` is the pass-through chord. The hint chip stays `Ctrl+T` to match the Codex app.
- A tool row with no status marker (legacy or imported text such as `Reading 1 file`) renders as a stopped row with `•` and the first word as the tool name.
- Only `shell` maps to `Terminal`; a harness that already names its tool (`Bash`, `Read`, `Grep`) keeps that name.
- The failed badge counts `failed` rows only; declined and stopped rows keep their own markers without raising the red badge.
