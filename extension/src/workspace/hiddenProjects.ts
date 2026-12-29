import { projectFolderName, projectParentPath } from "./projects";

export type HiddenProject = {
  cwd: string;
  hiddenAt: number;
};

export type ProjectLabelEntry = {
  cwd: string;
  label: string;
};

/// Stored hidden projects survive reloads as a small cwd/hiddenAt list. Drop
/// malformed rows and duplicate cwds instead of failing the whole sidebar.
export function parseHiddenProjects(value: unknown): HiddenProject[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const hidden: HiddenProject[] = [];
  for (const entry of value) {
    if (!entry || typeof entry !== "object") continue;
    const cwd = (entry as { cwd?: unknown }).cwd;
    if (typeof cwd !== "string" || !cwd.trim() || seen.has(cwd)) continue;
    const hiddenAtValue = (entry as { hiddenAt?: unknown }).hiddenAt;
    const hiddenAt =
      typeof hiddenAtValue === "number" && Number.isFinite(hiddenAtValue)
        ? hiddenAtValue
        : 0;
    seen.add(cwd);
    hidden.push({ cwd, hiddenAt });
  }
  return hidden;
}

/// Hiding an already-hidden project refreshes its recency stamp and moves it
/// to the top, matching Orca's most-recently-hidden ordering.
export function hideProject(
  hidden: HiddenProject[],
  cwd: string,
  hiddenAt = Date.now(),
): HiddenProject[] {
  if (!cwd.trim()) return hidden;
  return [{ cwd, hiddenAt }, ...hidden.filter((entry) => entry.cwd !== cwd)];
}

export function showProject(hidden: HiddenProject[], cwd: string): HiddenProject[] {
  return hidden.filter((entry) => entry.cwd !== cwd);
}

/// Most recently hidden first, then by display label, so the list is stable.
export function sortHiddenProjects<T extends HiddenProject>(
  entries: T[],
  labelFor: (cwd: string) => string,
): T[] {
  return [...entries].sort(
    (a, b) => b.hiddenAt - a.hiddenAt || labelFor(a.cwd).localeCompare(labelFor(b.cwd)),
  );
}

/// Same-named projects carry their parent folder in every sidebar list, so a
/// hidden project keeps the disambiguating label even after its twin is shown.
export function projectDisplayLabels(entries: ProjectLabelEntry[]): Map<string, string> {
  const counts = new Map<string, number>();
  for (const entry of entries) {
    counts.set(entry.label, (counts.get(entry.label) ?? 0) + 1);
  }
  const labels = new Map<string, string>();
  for (const entry of entries) {
    const base = entry.label;
    if ((counts.get(base) ?? 0) > 1) {
      const parent = projectFolderName(projectParentPath(entry.cwd));
      labels.set(entry.cwd, parent ? `${parent}/${base}` : base);
    } else {
      labels.set(entry.cwd, base);
    }
  }
  return labels;
}
