# Baton Chrome Extension

MV3 browser surface for the local Baton runtime. This package is the extension only. It does not contain a harness runtime, a model catalog, or durable agent state. Those stay in the Baton host.

## Toolchain

- Bun (one lockfile: `bun.lock`)
- Vite
- TypeScript
- oxlint
- React

Do not add npm, yarn, or pnpm.

## Commands

```sh
bun install
bun run build     # Vite UI build, then service-worker build
bun run test      # manifest and built-output checks
bun run lint
bun run typecheck
bun run e2e       # build, pack, and drive the extension in headless Chrome
```

The first e2e run may need `bunx playwright install chromium`.

`bun run e2e` unpacks `baton-extension.zip` into a clean profile, loads it into headless Chrome for Testing through Playwright's `chromium` channel, triggers the toolbar action through the Chrome DevTools `Extensions.triggerAction` command, and verifies the workspace opens with no console errors. It runs headless so it does not take over the screen.

## Load unpacked

1. `bun run build`
2. Open `chrome://extensions`.
3. Enable Developer mode.
4. Choose "Load unpacked" and select `extension/dist`.
5. Click the Baton toolbar action.

## Permissions

The scaffold requests no permissions. Later slices add `tabs` for metadata, optional per-origin host permissions for page reads, `scripting` for snapshots, `identity` for browser OAuth where appropriate, `sessions` for undo, and `tabGroups` only when the user opts in. Every addition must be justified in the capability matrix.
