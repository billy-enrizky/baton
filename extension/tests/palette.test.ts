import { describe, expect, test } from "bun:test";
import {
  PALETTE_COMMANDS,
  PALETTE_GROUPS,
  paletteGroups,
  shortcutLabel,
} from "../src/workspace/paletteModel";

describe("command palette model", () => {
  test("groups every command in the fixed group order and keeps catalog order", () => {
    const groups = paletteGroups(PALETTE_COMMANDS);
    expect(groups.map((entry) => entry.group)).toEqual([...PALETTE_GROUPS]);
    const flat = groups.flatMap((entry) =>
      entry.commands.map((command) => command.id),
    );
    expect(flat).toEqual(PALETTE_COMMANDS.map((command) => command.id));
  });

  test("keeps every command id unique and every group populated", () => {
    const ids: string[] = PALETTE_COMMANDS.map((command) => command.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const group of PALETTE_GROUPS) {
      expect(PALETTE_COMMANDS.some((command) => command.group === group)).toBe(
        true,
      );
    }
  });

  test("opens every right panel destination and browser action from the palette", () => {
    const ids: string[] = PALETTE_COMMANDS.map((command) => command.id);
    for (const id of [
      "open-files",
      "open-changes",
      "open-checks",
      "open-worktrees",
      "open-agents",
      "open-usage",
      "open-activity",
      "open-browser",
      "new-tab",
      "read-active",
      "read-tabs",
    ]) {
      expect(ids).toContain(id);
    }
  });

  test("shortcut hints show Cmd on macOS and Ctrl elsewhere", () => {
    expect(shortcutLabel("Ctrl+B", "MacIntel")).toBe("Cmd+B");
    expect(shortcutLabel("Ctrl+Shift+E", "MacIntel")).toBe("Cmd+Shift+E");
    expect(shortcutLabel("Ctrl+Alt+B", "MacIntel")).toBe("Cmd+Alt+B");
    expect(shortcutLabel("Ctrl+B", "Win32")).toBe("Ctrl+B");
    expect(shortcutLabel("Ctrl+Shift+G", "Linux x86_64")).toBe("Ctrl+Shift+G");
    expect(shortcutLabel("Alt+T", "MacIntel")).toBe("Alt+T");
  });

  test("shortcut hints match the workspace bindings", () => {
    const hints: Record<string, string | undefined> = Object.fromEntries(
      PALETTE_COMMANDS.map((command) => [
        command.id,
        (command as { shortcut?: string }).shortcut,
      ]),
    );
    expect(hints["toggle-sidebar"]).toBe("Ctrl+B");
    expect(hints["toggle-right-panel"]).toBe("Ctrl+Alt+B");
    expect(hints["open-terminal"]).toBe("Alt+T");
    expect(hints["open-files"]).toBe("Ctrl+Shift+E");
    expect(hints["open-changes"]).toBe("Ctrl+Shift+G");
    expect(hints["find"]).toBe("Ctrl+F");
    expect(hints["pop-out"]).toBeUndefined();
  });
});
