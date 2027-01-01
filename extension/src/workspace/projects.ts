import type { ProjectChoice } from "./catalog";
import {
  transportDetailMessage,
  type BridgeState,
} from "./hostHealth";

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

export const CHOOSER_HELPER_UNRESPONSIVE = "Baton Helper is not responding.";

export type ChooserGatePhase = "ready" | "blocked" | "probing";

export type ChooserGateState = {
  phase: ChooserGatePhase;
  detail: string;
  /// Advances on every recovery so a timeout from a request that started
  /// before the recovery cannot lock the chooser again.
  epoch: number;
};

export type ChooserGateEvent =
  | { type: "chooser-failed"; detail: string; epoch: number }
  | { type: "retry-start" }
  | { type: "retry-ok" }
  | { type: "retry-failed"; detail: string };

export const initialChooserGate: ChooserGateState = {
  phase: "ready",
  detail: "",
  epoch: 0,
};

/// One explicit phase owns whether the chooser's helper-backed controls are
/// usable. A transport failure locks the chooser; only a successful Try again
/// probe unlocks it, so an unrelated background reply resolving cannot clear
/// the lock out from under the pointer. A probe decides the outcome while it
/// is in flight, and a stale failure from an older epoch is dropped.
export function reduceChooserGate(
  state: ChooserGateState,
  event: ChooserGateEvent,
): ChooserGateState {
  switch (event.type) {
    case "chooser-failed":
      if (state.phase === "probing") return state;
      if (event.epoch !== state.epoch) return state;
      return { phase: "blocked", detail: event.detail, epoch: state.epoch };
    case "retry-start":
      if (state.phase === "probing") return state;
      return { phase: "probing", detail: state.detail, epoch: state.epoch };
    case "retry-ok":
      if (state.phase !== "probing") return state;
      return { phase: "ready", detail: "", epoch: state.epoch + 1 };
    case "retry-failed":
      if (state.phase !== "probing") return state;
      return { phase: "blocked", detail: event.detail, epoch: state.epoch };
  }
}

export type ChooserGateLock = {
  locked: boolean;
  /// Non-null only when the chooser should show the plain-language helper
  /// message in place of its preview line.
  detail: string | null;
};

/// A locked chooser disables every helper-backed control. The helper gate
/// keeps the detail of its own failure; an unreachable or reconnecting bridge
/// locks the chooser too, and only the first case replaces the preview.
export function chooserGateLock(
  gate: ChooserGateState,
  bridge: BridgeState,
): ChooserGateLock {
  if (gate.phase !== "ready") {
    const detail =
      gate.detail || (bridge.kind === "unavailable" ? bridge.detail : "");
    return { locked: true, detail: detail || CHOOSER_HELPER_UNRESPONSIVE };
  }
  if (bridge.kind === "unavailable") {
    return { locked: true, detail: bridge.detail || CHOOSER_HELPER_UNRESPONSIVE };
  }
  if (bridge.kind === "connecting") return { locked: true, detail: null };
  return { locked: false, detail: null };
}

export type ProjectChoiceView = {
  state: "idle" | "checking" | "existing" | "create" | "error" | "blocked";
  message: string;
  canSubmit: boolean;
  actionLabel: string;
};

/// `error` is a folder preview that failed for the typed path, so submit stays
/// disabled until the input changes. `actionError` is a failed Open project,
/// Start without a folder, or Select folder attempt: it owns the message but
/// leaves submit enabled when the same input still has a valid preview, so the
/// user can retry without editing the folder.
export function projectChoiceView(
  choice: ProjectChoice | null,
  error: string | null,
  checking: boolean,
  lockDetail: string | null = null,
  actionError: string | null = null,
): ProjectChoiceView {
  if (lockDetail !== null) {
    return {
      state: "blocked",
      message: transportDetailMessage(lockDetail) || CHOOSER_HELPER_UNRESPONSIVE,
      canSubmit: false,
      actionLabel: "Open project",
    };
  }
  if (error) {
    return {
      state: "error",
      message: transportDetailMessage(error),
      canSubmit: false,
      actionLabel: "Open project",
    };
  }
  if (actionError) {
    return {
      state: "error",
      message: transportDetailMessage(actionError),
      canSubmit: choice !== null,
      actionLabel: choice?.will_create ? "Create project" : "Open project",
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
