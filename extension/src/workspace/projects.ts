export type ProjectOption = {
  cwd: string;
  label: string;
  count: number;
};

/// Filters sidebar project entries by label, folder name, or full path.
export function filterProjects(entries: ProjectOption[], query: string) {
  const needle = query.trim().toLowerCase();
  if (!needle) return entries;
  return entries.filter((entry) =>
    [entry.label, entry.cwd].some((value) => value.toLowerCase().includes(needle)),
  );
}
