# Extension OpenBrowser setup

## Sub-features

- `extension/src/workspace/openBrowserSetup.ts` owns the Settings OpenBrowser section with one explicit lifecycle: the boot `openbrowser-ensure` run that installs the CLI and the missing harness MCP entries, and the three manual `openbrowser-install` actions (CLI, MCP, skills) from one per-kind controller.
- The boot ensure starts at most once (`beginOpenBrowserEnsure` ignores a second begin while its phase is not `idle` or its request id is non-zero). Its loading line (`Setting up OpenBrowser...`) carries a spinner, `aria-busy`, and `role="status"`; its reply settles that line on the current request id only, and a failed `openbrowser-status` check records a plain error (`openBrowserCheckFailed`) instead of a loading line that never settles.
- A manual install supersedes the boot ensure line (`beginOpenBrowserInstall` sets it back to `idle` with the same request id), so a late ensure reply paints neither a notice nor an error and never clears a failed kind; `isOpenBrowserEnsureCurrent` checks the request id and running phase before any ensure reply touches the section.
- Each kind (`cli`, `mcp`, `skills`) owns at most one in-flight request, one monotonic request id, and one failure with the exact `{ kind, target, cwd }` payload Try again replays. A repeat click on a busy kind is dropped, another kind starts independently without clearing the first kind's spinner, notice, or failure, and only the newest request id for a kind settles its spinner, notice, or failure (`isOpenBrowserInstallCurrent`).
- A failed kind clears its spinner and shows the plain error with Try again inline on that kind only (`data-openbrowser-error`, `data-action="retry-openbrowser-<kind>"`, `role="alert"`, `session-error--row`), never the workspace banner; a transport failure reads `Baton Helper is not responding.` and a host error keeps its own message. `retryOpenBrowserInstall` replays the exact failed payload and `retryInstallOpenBrowser` returns focus to that kind's button so keyboard users land back on the control.
- A successful reply shows `OpenBrowser CLI installed.`, `OpenBrowser connected to <target>.` / `OpenBrowser is already connected to <target>.`, or `OpenBrowser skills installed.` (`data-openbrowser-notice`, `role="status"`), naming the harness label rather than the raw target id. Every busy button shows its own label (`Installing...` or `Adding...`), a spinner, `aria-busy`, and `disabled`; the other kinds stay enabled.

## How to get to it (user POV)

Open Settings, then OpenBrowser. On a fresh profile the section shows `Setting up OpenBrowser...` with a spinner while the host installs the CLI and harness MCP entries, then settles a plain status line. The Install CLI, Add MCP, and Install skills buttons work independently: click one and only that button spins and locks; if the helper times out, the plain `Baton Helper is not responding.` message appears under that button with Try again, and clicking Try again resends the same request and puts focus back on the button. A failure on one kind stays on screen while another kind starts and succeeds.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_E2E_OPENBROWSER_RACE_SCREENSHOT=/tmp/openbrowser-race.png BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e `proveOpenBrowserSetupLifecycle` turns on an init script gate (`sessionStorage["batonOpenBrowserGate"] = "on"`) that answers `openbrowser-status` with a not-installed status, holds `openbrowser-ensure`, and holds each `openbrowser-install` kind. It reloads into the held boot ensure and asserts the `Setting up OpenBrowser...` loading line (role status, `aria-busy`, spinner, one status call, one ensure call); clicks Install skills and asserts its spinner, disabled button, enabled CLI and MCP buttons, and that a malformed second click sends nothing; resolves the held ensure and asserts it is superseded (no ensure line, skills still spinning, the version text never appears); fails the skills install with a transport timeout and asserts the inline `Baton Helper is not responding.` error with Try again, no workspace banner, and an idle button; holds and clicks Add MCP while the skills failure stays, resolves MCP success into `OpenBrowser connected to Claude project.`, then clicks Try again for skills, asserts `OpenBrowser skills installed.`, three total installs, the retry payload matching the first (kind, target, cwd), and focus on the skills button; finally turns the gate off, reloads, and checks the real `openbrowser-ai 0.1.260` status with no notices, errors, or ensure line.

## Gotchas

- The boot ensure is one shot: `beginOpenBrowserEnsure` refuses a second begin, and `openBrowserCheckFailed` only records a pre-ensure status failure while no ensure request has started.
- A manual install clears the boot ensure line even if the ensure reply has not landed, so the reply must check `isOpenBrowserEnsureCurrent` before calling `setOpenBrowser` or anything else.
- Starting a manual install clears only that kind's previous notice and failure; another kind's spinner, notice, and failure stay untouched.
- A retry is not a new payload: `retryOpenBrowserInstall` replays the failed `{ kind, target, cwd }` even if the workspace or MCP target selection changed since the click.
- OpenBrowser failures are local to the section and are deliberately not wired into `clearTransportErrors` (same as other inline action rows); a newer request is the only thing that clears a failure.
- Unit proof: `extension/tests/openBrowserSetup.test.ts` (25 tests / 75 expects) drives `beginOpenBrowserEnsure`, `isOpenBrowserEnsureCurrent`, `openBrowserEnsureSettled`, `openBrowserCheckFailed`, `beginOpenBrowserInstall`, `isOpenBrowserInstallCurrent`, `openBrowserInstallDone`, `openBrowserInstallFailed`, `retryOpenBrowserInstall`, the view helpers, and the plain-English notices.
- Formal proof: `local_docs/verification/extension-openbrowser-setup-state-machine/` (19 invariants, 12 mutants caught, 6,575 generated / 1,432 distinct states / depth 10, 7-state / 17-arrow statechart at `local_docs/verification/evidence/extension-openbrowser-setup-statechart-20270102/`).
