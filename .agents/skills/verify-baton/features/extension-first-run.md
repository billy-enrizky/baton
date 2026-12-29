# Extension first-run landing

## Sub-features

- After choosing a project, `extension/src/workspace/App.tsx` renders a centered onboarding landing (`data-first-run="true"`, `data-onboarding-landing`) with only the Baton brand heading, the project name, and `Change project` (`data-action="change-project"`). The rail, sidebar, local import, quick commands, session settings, status bar, context card, thread inspector, tab activity, transcript, right panel, handoff, and subagent sheet stay hidden until a thread starts, the demo runs, onboarding is dismissed, or an explicit command leaves onboarding.
- `extension/src/workspace/providerSetupModel.ts` decides readiness (`harnessReady`, `readyHarness`, `pickInitialHarness`), the setup methods (`SETUP_METHODS`: subscription, API key, Bedrock, Vertex, Azure, gateway, Vercel), default endpoints, and the auth-test/auth-save argument shapes. First load fetches `harnesses` and `profiles` together and prefers a ready harness.
- `extension/src/workspace/ProviderSetup.tsx` renders the Connect AI sheet when no harness is ready, including the guided install and sign-in or API-key flows. When a harness is ready, the landing shows the Get started checklist and a ready composer.
- `Start a thread` switches to a ready harness when the selected harness is uninstalled. The first-run composer only targets a ready harness: selecting an uninstalled harness hides the composer.
- Explicit commands leave onboarding: Resume local session opens the sidebar with its session list, `Alt+T` opens the terminal panel, palette panel commands open their surface, and `/terminal` opens the terminal.
- `extension/src/workspace/Tour.tsx` and `tourModel.ts` run the five-step spotlight tour (composer, harness picker, Files rail, sidebar toggle, command palette). Skip, Escape, and Done save `tourDone` in extension storage.

## How to get to it (user POV)

Open the extension with no thread, choose a project or Start without a folder, and read the landing. Connect AI if needed, or start a thread to enter the workspace. Change project returns to the chooser with the current folder filled in.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

`assertFirstRunLanding` in `extension/tests/e2e/extension.e2e.ts` waits for `[data-first-run="true"]` and `[data-onboarding-landing]`, checks that the rail, sidebar, local import, quick commands, session settings, status bar, context card, thread inspector, tab activity, transcript, right panel, handoff, and subagent sheet are all absent, asserts `Change project`, the `Baton` heading, and the project name. The packed e2e then reloads with cleared storage to prove Resume local session, `Alt+T`, and the ready-harness composer path leave onboarding, and exercises the tour. `BATON_E2E_PROVIDER_SETUP_SCREENSHOT` and the tour screenshot hooks capture the surfaces.

## Gotchas

- `Change project` returns to the chooser with the current folder filled in.
- The tour yields to the real workspace so every spotlight has a real target.
- Onboarding state lives in `chrome.storage.local` (`providerOnboardingDismissed`, `tourDone`, and thread keys); the e2e clears the relevant keys to re-enter landing.
- The first-run composer targets a ready harness; an uninstalled selection hides the composer and `Start a thread` switches back to a ready harness.
- A leaked transcript or right panel fails `assertFirstRunLanding` with the leaked surface name.

## Proof

- `extension/tests/providerSetupModel.test.ts` (17 tests): readiness, first ready harness, stored thread provider, install plan validation, auth-save argument shapes, setup methods, default endpoints, prerequisite notices.
- `extension/tests/provider-setup-dom.test.tsx` (10 tests): API key connect, rejected key messaging, custom gateway, missing-harness install, subscription sign-in device code, ready onboarding checklist, Settings connected state.
- Packed Chrome e2e `assertFirstRunLanding` and landing, tour, and explicit-command blocks.
