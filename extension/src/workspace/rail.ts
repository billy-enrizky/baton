export const RAIL_DESTINATIONS = [
  { id: "workspaces", label: "Workspaces" },
  { id: "threads", label: "Threads" },
  { id: "activity", label: "Activity" },
  { id: "changes", label: "Changes" },
  { id: "files", label: "Files" },
  { id: "skills", label: "Skills and MCP" },
  { id: "automations", label: "Automations" },
  { id: "tasks", label: "Tasks" },
  { id: "usage", label: "Usage" },
  { id: "browser", label: "Browser" },
  { id: "openbrowser", label: "OpenBrowser" },
] as const;

export type RailDestinationId = (typeof RAIL_DESTINATIONS)[number]["id"];

const railIds = new Set<string>(RAIL_DESTINATIONS.map((item) => item.id));

/// Stored hidden ids can outlive a rail item; drop unknown entries and keep
/// the canonical rail order so the toggle result is deterministic.
export function parseRailHidden(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const hidden = new Set(
    value.filter((entry): entry is string => typeof entry === "string" && railIds.has(entry)),
  );
  return RAIL_DESTINATIONS.map((item) => item.id).filter((id) => hidden.has(id));
}

export function toggleRailHidden(hidden: string[], id: string): string[] {
  if (!railIds.has(id)) return parseRailHidden(hidden);
  const next = new Set(parseRailHidden(hidden));
  if (next.has(id)) next.delete(id);
  else next.add(id);
  return RAIL_DESTINATIONS.map((item) => item.id).filter((entry) => next.has(entry));
}
