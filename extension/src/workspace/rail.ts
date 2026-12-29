/// Rail destinations. Threads always shows and projects are the collapsible
/// groups inside it, so there is no separate Projects destination. The rest
/// are optional and stay off the rail until added from Customize rail.
export const RAIL_DESTINATIONS = [
  { id: "threads", label: "Threads", optional: false },
  { id: "activity", label: "Activity", optional: true },
  { id: "changes", label: "Changes", optional: true },
  { id: "files", label: "Files", optional: true },
  { id: "skills", label: "Skills and MCP", optional: true },
  { id: "automations", label: "Automations", optional: true },
  { id: "tasks", label: "Tasks", optional: true },
  { id: "usage", label: "Usage", optional: true },
  { id: "browser", label: "Browser", optional: true },
  { id: "openbrowser", label: "OpenBrowser", optional: true },
] as const;

export type RailDestinationId = (typeof RAIL_DESTINATIONS)[number]["id"];

const optionalIds: string[] = RAIL_DESTINATIONS.filter((item) => item.optional).map(
  (item) => item.id,
);

export function isOptionalRailId(id: string): boolean {
  return optionalIds.includes(id);
}

/// A first run shows only Threads and Settings; projects live under Threads.
export function defaultRailHidden(): string[] {
  return [...optionalIds];
}

/// Stored hidden ids can outlive a rail item; drop unknown entries and keep
/// the canonical rail order so the toggle result is deterministic. A stored
/// array is a real choice and is kept as written, so an empty array means the
/// user added every optional destination; a missing value means the rail was
/// never customized and the default stays.
export function parseRailHidden(value: unknown): string[] {
  if (!Array.isArray(value)) return defaultRailHidden();
  const hidden = new Set(
    value.filter(
      (entry): entry is string => typeof entry === "string" && isOptionalRailId(entry),
    ),
  );
  return optionalIds.filter((id) => hidden.has(id));
}

export function toggleRailHidden(hidden: string[], id: string): string[] {
  if (!isOptionalRailId(id)) return parseRailHidden(hidden);
  const next = new Set(parseRailHidden(hidden));
  if (next.has(id)) next.delete(id);
  else next.add(id);
  return optionalIds.filter((entry) => next.has(entry));
}
