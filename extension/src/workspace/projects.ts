import type { ProjectChoice } from "./catalog";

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

export type ProjectChoiceView = {
  state: "idle" | "checking" | "existing" | "create" | "error";
  message: string;
  canSubmit: boolean;
  actionLabel: string;
};

export function projectChoiceView(
  choice: ProjectChoice | null,
  error: string | null,
  checking: boolean,
): ProjectChoiceView {
  if (error) {
    return { state: "error", message: error, canSubmit: false, actionLabel: "Open project" };
  }
  if (checking) {
    return { state: "checking", message: "Checking folder...", canSubmit: false, actionLabel: "Open project" };
  }
  if (!choice) {
    return {
      state: "idle",
      message: "Type a folder path or name, or select a folder on this computer.",
      canSubmit: false,
      actionLabel: "Open project",
    };
  }
  if (choice.will_create) {
    return {
      state: "create",
      message: `New folder will be created at ${choice.path}`,
      canSubmit: true,
      actionLabel: "Create project",
    };
  }
  return {
    state: "existing",
    message: choice.is_git
      ? `${choice.path} is a git repository`
      : `${choice.path} is an existing folder`,
    canSubmit: true,
    actionLabel: "Open project",
  };
}
