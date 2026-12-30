import type { ProjectChoice } from "./catalog";
import { transportDetailMessage } from "./hostHealth";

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

/// The folder that contains the project, for the muted second line of the
/// recent list. The root's own name is already the first line.
export function projectParentPath(root: string): string {
  const trimmed = root.replace(/[\\/]+$/, "");
  const index = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  if (index <= 0) return root;
  return trimmed.slice(0, index);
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
    return {
      state: "error",
      message: transportDetailMessage(error),
      canSubmit: false,
      actionLabel: "Open project",
    };
  }
  if (checking) {
    return { state: "checking", message: "Checking folder...", canSubmit: false, actionLabel: "Open project" };
  }
  if (!choice) {
    return {
      state: "idle",
      message: "",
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

/// The last path segment, used for project marks and parent-folder labels.
export function projectFolderName(path: string): string {
  const trimmed = path.trim().replace(/[\\/]+$/, "");
  if (!trimmed) return "";
  const index = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return index >= 0 ? trimmed.slice(index + 1) : trimmed;
}

/// A compact two-letter mark for a project label.
export function projectInitials(name: string): string {
  const parts = name
    .replace(/[^a-zA-Z0-9]+/g, " ")
    .trim()
    .split(/\s+/)
    .filter(Boolean);
  const first = parts[0]?.[0] ?? "W";
  const second = parts[1]?.[0] ?? "";
  return `${first}${second}`.toUpperCase();
}
