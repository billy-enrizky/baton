export const PALETTE_GROUPS = [
  "Thread actions",
  "Turn",
  "Panels",
  "Browser",
  "Workspace",
  "Window",
] as const;

export type PaletteGroup = (typeof PALETTE_GROUPS)[number];

export type PaletteCommandSpec = {
  id: string;
  label: string;
  group: PaletteGroup;
  shortcut?: string;
};

export const PALETTE_COMMANDS = [
  { id: "new-thread", label: "New thread", group: "Thread actions", shortcut: "Alt+N" },
  {
    id: "find",
    label: "Find in transcript",
    group: "Thread actions",
    shortcut: "Ctrl+F",
  },
  {
    id: "resume",
    label: "Resume local session",
    group: "Thread actions",
  },
  {
    id: "next-thread",
    label: "Next thread",
    group: "Thread actions",
    shortcut: "Alt+Right",
  },
  {
    id: "previous-thread",
    label: "Previous thread",
    group: "Thread actions",
    shortcut: "Alt+Left",
  },
  {
    id: "delete-thread",
    label: "Delete active thread",
    group: "Thread actions",
  },
  {
    id: "steer",
    label: "Steer running turn",
    group: "Turn",
  },
  {
    id: "interrupt",
    label: "Interrupt running turn",
    group: "Turn",
  },
  {
    id: "retry",
    label: "Retry last failed turn",
    group: "Turn",
  },
  {
    id: "toggle-sidebar",
    label: "Toggle thread sidebar",
    group: "Panels",
    shortcut: "Ctrl+B",
  },
  {
    id: "toggle-right-panel",
    label: "Toggle right panel",
    group: "Panels",
    shortcut: "Ctrl+Alt+B",
  },
  {
    id: "open-terminal",
    label: "Open terminal",
    group: "Panels",
    shortcut: "Alt+T",
  },
  {
    id: "open-checks",
    label: "Open checks",
    group: "Panels",
  },
  {
    id: "open-worktrees",
    label: "Open worktrees",
    group: "Panels",
  },
  {
    id: "open-agents",
    label: "Open agents",
    group: "Panels",
  },
  {
    id: "new-tab",
    label: "New browser tab",
    group: "Browser",
  },
  {
    id: "read-active",
    label: "Read active page",
    group: "Browser",
  },
  {
    id: "read-tabs",
    label: "Read tabs",
    group: "Browser",
  },
  {
    id: "focus-open-url",
    label: "Open URL",
    group: "Browser",
  },
  {
    id: "focus-search",
    label: "Search the web",
    group: "Browser",
  },
  {
    id: "open-workspace",
    label: "Open workspace",
    group: "Workspace",
  },
  {
    id: "open-files",
    label: "Open files",
    group: "Workspace",
    shortcut: "Ctrl+Shift+E",
  },
  {
    id: "open-changes",
    label: "Open changes",
    group: "Workspace",
    shortcut: "Ctrl+Shift+G",
  },
  {
    id: "open-usage",
    label: "Open usage",
    group: "Workspace",
    shortcut: "Alt+U",
  },
  {
    id: "open-activity",
    label: "Open activity",
    group: "Workspace",
    shortcut: "Alt+A",
  },
  {
    id: "open-browser",
    label: "Open browser tabs",
    group: "Workspace",
  },
  {
    id: "open-skills",
    label: "Open Skills and MCP",
    group: "Workspace",
    shortcut: "Alt+I",
  },
  {
    id: "open-automations",
    label: "Open automations",
    group: "Workspace",
    shortcut: "Alt+O",
  },
  {
    id: "open-tasks",
    label: "Open tasks",
    group: "Workspace",
    shortcut: "Alt+K",
  },
  {
    id: "openbrowser",
    label: "Open OpenBrowser settings",
    group: "Workspace",
  },
  {
    id: "open-settings",
    label: "Open settings",
    group: "Workspace",
    shortcut: "Alt+S",
  },
  {
    id: "switch-account",
    label: "Switch harness account",
    group: "Workspace",
  },
  {
    id: "add-quick-command",
    label: "Add quick command",
    group: "Workspace",
  },
  {
    id: "pop-out",
    label: "Open workspace in a new window",
    group: "Window",
  },
] as const satisfies readonly PaletteCommandSpec[];

export type PaletteCommandId = (typeof PALETTE_COMMANDS)[number]["id"];

export function paletteGroups<T extends PaletteCommandSpec>(
  commands: readonly T[],
): { group: PaletteGroup; commands: T[] }[] {
  const groups: { group: PaletteGroup; commands: T[] }[] = [];
  for (const group of PALETTE_GROUPS) {
    const entries = commands.filter((command) => command.group === group);
    if (entries.length > 0) groups.push({ group, commands: entries });
  }
  return groups;
}

export function shortcutLabel(shortcut: string, platform: string): string {
  if (!/mac/i.test(platform)) return shortcut;
  return shortcut.replace(/\bCtrl\b/g, "Cmd");
}
