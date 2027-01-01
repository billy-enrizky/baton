import { describe, expect, test } from "bun:test";
import {
  CHOOSER_HELPER_UNRESPONSIVE,
  chooserGateLock,
  filterProjects,
  initialChooserGate,
  projectChoiceView,
  projectFolderName,
  projectInitials,
  projectParentPath,
  reduceChooserGate,
} from "../src/workspace/projects";

const entries = [
  { cwd: "/work/baton", label: "baton", count: 3 },
  { cwd: "/work/site", label: "Baton site", count: 1 },
  { cwd: "/work/orca", label: "orca", count: 2 },
];

describe("project filter", () => {
  test("matches label and path case-insensitively", () => {
    expect(filterProjects(entries, "BATON").map((entry) => entry.cwd)).toEqual([
      "/work/baton",
      "/work/site",
    ]);
    expect(filterProjects(entries, "orca").map((entry) => entry.cwd)).toEqual([
      "/work/orca",
    ]);
    expect(filterProjects(entries, "/work/site").map((entry) => entry.cwd)).toEqual([
      "/work/site",
    ]);
    expect(filterProjects(entries, "  ")).toBe(entries);
    expect(filterProjects(entries, "missing")).toEqual([]);
  });
});

describe("project choice view", () => {
  test("asks for a folder until input resolves", () => {
    const idle = projectChoiceView(null, null, false);
    expect(idle.state).toBe("idle");
    expect(idle.canSubmit).toBe(false);
    const checking = projectChoiceView(null, null, true);
    expect(checking.state).toBe("checking");
    expect(checking.canSubmit).toBe(false);
  });

  test("labels existing folders, git repositories, and new folders", () => {
    const existing = projectChoiceView(
      { path: "/work/app", name: "app", exists: true, will_create: false, is_git: false },
      null,
      false,
    );
    expect(existing.state).toBe("existing");
    expect(existing.canSubmit).toBe(true);
    expect(existing.actionLabel).toBe("Open project");

    const git = projectChoiceView(
      { path: "/work/app", name: "app", exists: true, will_create: false, is_git: true },
      null,
      false,
    );
    expect(git.message).toContain("git repository");

    const fresh = projectChoiceView(
      { path: "/work/new", name: "new", exists: false, will_create: true, is_git: false },
      null,
      false,
    );
    expect(fresh.state).toBe("create");
    expect(fresh.actionLabel).toBe("Create project");
    expect(fresh.message).toContain("/work/new");
  });

  test("shows host errors inline and disables submit", () => {
    const view = projectChoiceView(null, "Project folder cannot contain ..", false);
    expect(view.state).toBe("error");
    expect(view.canSubmit).toBe(false);
    expect(view.message).toContain("..");
  });

  test("turns raw transport timeouts into plain helper copy", () => {
    const view = projectChoiceView(
      null,
      "Error: native host timed out (project-pick-folder)",
      false,
    );
    expect(view.state).toBe("error");
    expect(view.message).toBe("Baton Helper is not responding.");
  });

  test("shows the blocked view with the plain helper message", () => {
    const view = projectChoiceView(
      null,
      null,
      false,
      "Error: native host timed out (project-pick-folder)",
    );
    expect(view.state).toBe("blocked");
    expect(view.canSubmit).toBe(false);
    expect(view.message).toBe(CHOOSER_HELPER_UNRESPONSIVE);
    const idle = projectChoiceView(
      { path: "/work/app", name: "app", exists: true, will_create: false, is_git: true },
      null,
      false,
      "native host disconnected",
    );
    expect(idle.state).toBe("blocked");
    expect(idle.canSubmit).toBe(false);
  });

  test("a failed action keeps its message and leaves submit enabled for the same input", () => {
    const choice = {
      path: "/work/app",
      name: "app",
      exists: true,
      will_create: false,
      is_git: false,
    };
    const view = projectChoiceView(
      choice,
      null,
      false,
      null,
      "That folder cannot be opened.",
    );
    expect(view.state).toBe("error");
    expect(view.message).toBe("That folder cannot be opened.");
    expect(view.canSubmit).toBe(true);
    expect(view.actionLabel).toBe("Open project");

    const fresh = projectChoiceView(
      { path: "/work/new", name: "new", exists: false, will_create: true, is_git: false },
      null,
      false,
      null,
      "Could not create the folder.",
    );
    expect(fresh.state).toBe("error");
    expect(fresh.canSubmit).toBe(true);
    expect(fresh.actionLabel).toBe("Create project");
  });

  test("a failed action without a valid preview shows the plain error and keeps submit disabled", () => {
    const view = projectChoiceView(
      null,
      null,
      false,
      null,
      "Could not create the workspace.",
    );
    expect(view.state).toBe("error");
    expect(view.message).toBe("Could not create the workspace.");
    expect(view.canSubmit).toBe(false);
    const transport = projectChoiceView(
      null,
      null,
      false,
      null,
      "Error: native host timed out (project-scratch)",
    );
    expect(transport.message).toBe("Baton Helper is not responding.");
    expect(transport.canSubmit).toBe(false);
  });

  test("a preview error and the helper lock both win over a failed action", () => {
    const choice = {
      path: "/work/app",
      name: "app",
      exists: true,
      will_create: false,
      is_git: false,
    };
    const preview = projectChoiceView(
      choice,
      "Project folder cannot contain ..",
      false,
      null,
      "That folder cannot be opened.",
    );
    expect(preview.state).toBe("error");
    expect(preview.message).toContain("..");
    expect(preview.canSubmit).toBe(false);
    const blocked = projectChoiceView(
      choice,
      null,
      false,
      "native host disconnected",
      "That folder cannot be opened.",
    );
    expect(blocked.state).toBe("blocked");
    expect(blocked.canSubmit).toBe(false);
  });
});

describe("chooser helper gate", () => {
  const failure = "Error: native host timed out (project-pick-folder)";

  test("locks on a current-epoch failure and unlocks only through a probe", () => {
    const blocked = reduceChooserGate(initialChooserGate, {
      type: "chooser-failed",
      detail: failure,
      epoch: 0,
    });
    expect(blocked.phase).toBe("blocked");
    expect(blocked.detail).toBe(failure);
    const lock = chooserGateLock(blocked, { kind: "connected" });
    expect(lock.locked).toBe(true);
    expect(lock.detail).toBe(failure);

    const probing = reduceChooserGate(blocked, { type: "retry-start" });
    expect(probing.phase).toBe("probing");
    const ready = reduceChooserGate(probing, { type: "retry-ok" });
    expect(ready.phase).toBe("ready");
    expect(ready.epoch).toBe(1);
    expect(chooserGateLock(ready, { kind: "connected" })).toEqual({
      locked: false,
      detail: null,
    });
  });

  test("keeps the block through every event that is not a probe", () => {
    const blocked = reduceChooserGate(initialChooserGate, {
      type: "chooser-failed",
      detail: failure,
      epoch: 0,
    });
    expect(
      reduceChooserGate(blocked, {
        type: "chooser-failed",
        detail: failure,
        epoch: 0,
      }),
    ).toEqual(blocked);
    expect(
      reduceChooserGate(blocked, { type: "retry-failed", detail: failure }),
    ).toBe(blocked);
    expect(reduceChooserGate(blocked, { type: "retry-ok" })).toBe(blocked);
    expect(chooserGateLock(blocked, { kind: "connected" }).locked).toBe(true);
  });

  test("a stale timeout never re-locks the chooser", () => {
    const blocked = reduceChooserGate(initialChooserGate, {
      type: "chooser-failed",
      detail: failure,
      epoch: 0,
    });
    const probing = reduceChooserGate(blocked, { type: "retry-start" });
    expect(probing.phase).toBe("probing");
    const ready = reduceChooserGate(probing, { type: "retry-ok" });
    expect(ready.phase).toBe("ready");
    expect(ready.epoch).toBe(1);

    expect(
      reduceChooserGate(ready, { type: "chooser-failed", detail: failure, epoch: 0 }),
    ).toBe(ready);
    const fresh = reduceChooserGate(ready, {
      type: "chooser-failed",
      detail: failure,
      epoch: 1,
    });
    expect(fresh.phase).toBe("blocked");
  });

  test("one probe decides the outcome while it is in flight", () => {
    const blocked = reduceChooserGate(initialChooserGate, {
      type: "chooser-failed",
      detail: failure,
      epoch: 0,
    });
    const probing = reduceChooserGate(blocked, { type: "retry-start" });
    expect(reduceChooserGate(probing, { type: "retry-start" })).toBe(probing);
    expect(
      reduceChooserGate(probing, { type: "chooser-failed", detail: failure, epoch: 0 }),
    ).toBe(probing);

    const failed = reduceChooserGate(probing, {
      type: "retry-failed",
      detail: "Error: native host timed out (status)",
    });
    expect(failed.phase).toBe("blocked");
    expect(failed.epoch).toBe(0);
    expect(reduceChooserGate(failed, { type: "retry-ok" })).toBe(failed);
    expect(reduceChooserGate(failed, { type: "retry-start" }).phase).toBe("probing");
  });

  test("an unreachable or connecting bridge locks the chooser", () => {
    expect(chooserGateLock(initialChooserGate, { kind: "connected" })).toEqual({
      locked: false,
      detail: null,
    });
    const unavailable = chooserGateLock(initialChooserGate, {
      kind: "unavailable",
      detail: "native host disconnected",
      helperMissing: false,
    });
    expect(unavailable).toEqual({
      locked: true,
      detail: "native host disconnected",
    });
    expect(chooserGateLock(initialChooserGate, { kind: "connecting" })).toEqual({
      locked: true,
      detail: null,
    });
  });
});

describe("project parent path", () => {
  test("returns the containing folder for a root", () => {
    expect(projectParentPath("/Users/me/Documents/site")).toBe(
      "/Users/me/Documents",
    );
    expect(projectParentPath("/Users/me/Documents/site/")).toBe(
      "/Users/me/Documents",
    );
    expect(projectParentPath("/")).toBe("/");
  });
});

describe("project helpers", () => {
  test("reads the folder name and builds a compact mark", () => {
    expect(projectFolderName("/Users/me/Documents/site/")).toBe("site");
    expect(projectFolderName("C:\\work\\app")).toBe("app");
    expect(projectFolderName("")).toBe("");
    expect(projectInitials("Baton site")).toBe("BS");
    expect(projectInitials("baton")).toBe("B");
    expect(projectInitials("  ")).toBe("W");
  });
});
