import { describe, expect, it } from "bun:test";
import {
  INITIAL_GIT_SETTINGS,
  beginFormSave,
  beginGitLoad,
  beginGitSave,
  editFormSave,
  editGitSettings,
  formSaveDone,
  formSaveFailed,
  formSaveView,
  gitLoadDone,
  gitLoadFailed,
  gitLoadUnavailable,
  gitSaveDone,
  gitSaveFailed,
  gitSettingsView,
  initialFormSave,
  isFormSaveCurrent,
  isGitNotRepositoryError,
  isGitRequestCurrent,
  resetFormSave,
  resetGitSettings,
  retryFormSave,
  retryGitLoad,
  retryGitSave,
  type GitSettingsState,
  type GitSettingsValues,
} from "../src/workspace/settingsSave";

const REPO_A = "/repo-a";
const REPO_B = "/repo-b";
const DRAFT: GitSettingsValues = {
  name: "Baton Test",
  email: "baton@example.com",
  default_branch: "main",
};
const EDITED: GitSettingsValues = { ...DRAFT, name: "Edited" };

function loaded(cwd = REPO_A): { state: GitSettingsState; requestId: number } {
  const begin = beginGitLoad(INITIAL_GIT_SETTINGS, cwd);
  if (!begin) throw new Error("load did not start");
  return { state: gitLoadDone(begin.state, begin.requestId), requestId: begin.requestId };
}

function saving(cwd = REPO_A, payload = DRAFT) {
  const { state } = loaded(cwd);
  const begin = beginGitSave(state, cwd, payload);
  if (!begin) throw new Error("save did not start");
  return { state: begin.state, requestId: begin.requestId };
}

type Project = { name: string; model: string; effort: string };
const PROJECT_A: Project = { name: "Project A", model: "m1", effort: "high" };
const PROJECT_B: Project = { name: "Project B", model: "m2", effort: "low" };
const KEY_A = "cwd:/repo-a";
const KEY_B = "cwd:/repo-b";

describe("github settings model: load", () => {
  it("starts idle for the cwd on screen and reads loading for a cwd with no state", () => {
    expect(gitSettingsView(INITIAL_GIT_SETTINGS, "")).toEqual({
      phase: "idle",
      busy: false,
      saving: false,
      editable: false,
      saved: false,
      error: null,
      retry: null,
    });
    expect(gitSettingsView(INITIAL_GIT_SETTINGS, REPO_A)).toEqual({
      phase: "loading",
      busy: true,
      saving: false,
      editable: false,
      saved: false,
      error: null,
      retry: null,
    });
  });

  it("starts one load per cwd and drops the repeat ask for the same cwd", () => {
    const begin = beginGitLoad(INITIAL_GIT_SETTINGS, ` ${REPO_A} `);
    expect(begin?.requestId).toBe(1);
    expect(begin?.state.cwd).toBe(REPO_A);
    expect(gitSettingsView(begin!.state, REPO_A)).toMatchObject({
      phase: "loading",
      busy: true,
      editable: false,
    });
    expect(beginGitLoad(begin!.state, REPO_A)).toBeNull();
  });

  it("loads ready with the form editable after the current reply", () => {
    const { state, requestId } = loaded();
    expect(isGitRequestCurrent(state, requestId)).toBe(false);
    expect(gitSettingsView(state, REPO_A)).toEqual({
      phase: "ready",
      busy: false,
      saving: false,
      editable: true,
      saved: false,
      error: null,
      retry: null,
    });
    expect(beginGitLoad(state, REPO_A)).toBeNull();
  });

  it("never shows one repository's ready form or saved notice under another cwd", () => {
    const { state } = loaded(REPO_A);
    const withSaved = gitSaveDone(saving().state, saving().requestId);
    expect(withSaved.saved).toBe(true);
    expect(gitSettingsView(withSaved, REPO_B)).toMatchObject({
      phase: "loading",
      editable: false,
      saved: false,
    });
    // A save for the cwd on screen is dropped when the state is another cwd.
    expect(beginGitSave(state, REPO_B, DRAFT)).toBeNull();
  });

  it("supersedes an in-flight load when the cwd switches and ignores the old reply", () => {
    const first = beginGitLoad(INITIAL_GIT_SETTINGS, REPO_A)!;
    const second = beginGitLoad(first.state, REPO_B)!;
    expect(second.requestId).toBe(2);
    expect(isGitRequestCurrent(second.state, first.requestId)).toBe(false);
    expect(isGitRequestCurrent(second.state, second.requestId)).toBe(true);
    expect(gitLoadDone(second.state, first.requestId)).toBe(second.state);
    expect(gitLoadUnavailable(second.state, first.requestId)).toBe(second.state);
    expect(gitLoadFailed(second.state, first.requestId, "timeout")).toBe(
      second.state,
    );
    const done = gitLoadDone(second.state, second.requestId);
    expect(done.cwd).toBe(REPO_B);
    expect(gitSettingsView(done, REPO_B).phase).toBe("ready");
  });

  it("keeps a load failure retryable and only treats the not-a-repository reply as unavailable", () => {
    const begin = beginGitLoad(INITIAL_GIT_SETTINGS, REPO_A)!;
    expect(isGitNotRepositoryError("git-settings cwd is not a git repository")).toBe(true);
    expect(isGitNotRepositoryError("Error: native host timed out (git-settings)")).toBe(false);

    const failed = gitLoadFailed(begin.state, begin.requestId, "Error: timed out");
    expect(gitSettingsView(failed, REPO_A)).toEqual({
      phase: "failed",
      busy: false,
      saving: false,
      editable: false,
      saved: false,
      error: "Error: timed out",
      retry: "load",
    });
    expect(beginGitSave(failed, REPO_A, DRAFT)).toBeNull();
    const retry = retryGitLoad(failed)!;
    expect(retry.requestId).toBe(begin.requestId + 1);
    expect(gitSettingsView(retry.state, REPO_A)).toMatchObject({
      phase: "loading",
      busy: true,
      error: null,
    });
    expect(beginGitLoad(retry.state, REPO_A)).toBeNull();
    expect(retryGitLoad(retry.state)).toBeNull();
  });

  it("treats the not-a-repository reply as unavailable and clears the failure", () => {
    const begin = beginGitLoad(INITIAL_GIT_SETTINGS, REPO_A)!;
    const unavailable = gitLoadUnavailable(begin.state, begin.requestId);
    expect(gitSettingsView(unavailable, REPO_A)).toEqual({
      phase: "unavailable",
      busy: false,
      saving: false,
      editable: false,
      saved: false,
      error: null,
      retry: null,
    });
    expect(retryGitLoad(unavailable)).toBeNull();
    expect(beginGitSave(unavailable, REPO_A, DRAFT)).toBeNull();
  });

  it("keeps a late load reply from settling after reset while seq stays monotonic", () => {
    const first = beginGitLoad(INITIAL_GIT_SETTINGS, REPO_A)!;
    const idled = resetGitSettings(first.state);
    expect(idled).toEqual({ ...INITIAL_GIT_SETTINGS, seq: first.requestId });
    const next = beginGitLoad(idled, REPO_A)!;
    expect(next.requestId).toBe(first.requestId + 1);
    expect(gitLoadDone(next.state, first.requestId)).toBe(next.state);
    expect(gitSaveDone(next.state, first.requestId)).toBe(next.state);
  });
});

describe("github settings model: save", () => {
  it("saves only from the ready form for the cwd on screen", () => {
    const pending = beginGitLoad(INITIAL_GIT_SETTINGS, REPO_A)!;
    expect(beginGitSave(pending.state, REPO_A, DRAFT)).toBeNull();
    const { state } = loaded();
    const save = beginGitSave(state, REPO_A, DRAFT)!;
    expect(save.requestId).toBe(state.seq + 1);
    expect(gitSettingsView(save.state, REPO_A)).toEqual({
      phase: "saving",
      busy: true,
      saving: true,
      editable: false,
      saved: false,
      error: null,
      retry: null,
    });
  });

  it("drops a repeat save while one is in flight", () => {
    const { state, requestId } = saving();
    expect(beginGitSave(state, REPO_A, EDITED)).toBeNull();
    expect(isGitRequestCurrent(state, requestId)).toBe(true);
    expect(state.seq).toBe(requestId);
  });

  it("shows the saved notice only after the current save lands", () => {
    const { state, requestId } = saving();
    expect(gitSaveDone(state, requestId - 1)).toBe(state);
    expect(gitSaveFailed(state, requestId - 1, "stale")).toBe(state);
    const done = gitSaveDone(state, requestId);
    expect(gitSettingsView(done, REPO_A)).toEqual({
      phase: "ready",
      busy: false,
      saving: false,
      editable: true,
      saved: true,
      error: null,
      retry: null,
    });
  });

  it("keeps the draft and the exact failed payload for Try again", () => {
    const { state, requestId } = saving(REPO_A, DRAFT);
    const failed = gitSaveFailed(state, requestId, "Error: timed out");
    expect(gitSettingsView(failed, REPO_A)).toEqual({
      phase: "ready",
      busy: false,
      saving: false,
      editable: true,
      saved: false,
      error: "Error: timed out",
      retry: "save",
    });
    const retry = retryGitSave(failed)!;
    expect(retry.payload).toEqual(DRAFT);
    expect(retry.requestId).toBe(requestId + 1);
    expect(retry.state.pending?.payload).toEqual(DRAFT);
    expect(gitSettingsView(retry.state, REPO_A)).toMatchObject({
      phase: "saving",
      saving: true,
      error: null,
    });
    expect(retryGitSave(retry.state)).toBeNull();
  });

  it("clears the saved notice and save failure on edit but keeps the draft semantics", () => {
    const { state, requestId } = saving();
    const done = gitSaveDone(state, requestId);
    const edited = editGitSettings(done);
    expect(edited.saved).toBe(false);
    expect(gitSettingsView(edited, REPO_A).saved).toBe(false);

    const failed = gitSaveFailed(state, requestId, "Error: timed out");
    const editedFailure = editGitSettings(failed);
    expect(editedFailure.failure).toBeNull();
    expect(retryGitSave(editedFailure)).toBeNull();
    expect(gitSettingsView(editedFailure, REPO_A).error).toBeNull();
    expect(editGitSettings(editedFailure)).toBe(editedFailure);
  });

  it("drops a stale save reply after the cwd switched and a new load started", () => {
    const { state: savingState, requestId: saveId } = saving(REPO_A);
    const switched = beginGitLoad(savingState, REPO_B)!;
    expect(switched.requestId).toBeGreaterThan(saveId);
    expect(isGitRequestCurrent(switched.state, saveId)).toBe(false);
    expect(gitSaveDone(switched.state, saveId)).toBe(switched.state);
    expect(gitSaveFailed(switched.state, saveId, "timeout")).toBe(switched.state);
    const doneB = gitLoadDone(switched.state, switched.requestId);
    expect(doneB.cwd).toBe(REPO_B);
    expect(doneB.saved).toBe(false);
    expect(gitSettingsView(doneB, REPO_B)).toMatchObject({
      phase: "ready",
      saved: false,
      error: null,
    });
  });

  it("keeps a load failure untouched by an edit that could not happen", () => {
    const begin = beginGitLoad(INITIAL_GIT_SETTINGS, REPO_A)!;
    const failed = gitLoadFailed(begin.state, begin.requestId, "Error: down");
    expect(editGitSettings(failed)).toBe(failed);
  });
});

describe("form save model: project and launch defaults", () => {
  it("starts clean for any key", () => {
    expect(formSaveView(initialFormSave<Project>(), KEY_A)).toEqual({
      busy: false,
      saved: false,
      error: null,
      retry: null,
    });
  });

  it("starts one save and drops a repeat click while it is in flight", () => {
    const begin = beginFormSave(initialFormSave<Project>(), KEY_A, PROJECT_A)!;
    expect(begin.requestId).toBe(1);
    const view = formSaveView(begin.state, KEY_A);
    expect(view.busy).toBe(true);
    expect(view.saved).toBe(false);
    expect(beginFormSave(begin.state, KEY_A, PROJECT_B)).toBeNull();
    expect(beginFormSave(begin.state, KEY_B, PROJECT_B)).toBeNull();
    expect(isFormSaveCurrent(begin.state, begin.requestId)).toBe(true);
  });

  it("shows the saved notice only for the key that saved", () => {
    const begin = beginFormSave(initialFormSave<Project>(), KEY_A, PROJECT_A)!;
    expect(formSaveDone(begin.state, begin.requestId - 1)).toBe(begin.state);
    const done = formSaveDone(begin.state, begin.requestId);
    expect(formSaveView(done, KEY_A)).toEqual({
      busy: false,
      saved: true,
      error: null,
      retry: null,
    });
    expect(formSaveView(done, KEY_B)).toEqual({
      busy: false,
      saved: false,
      error: null,
      retry: null,
    });
  });

  it("keeps a failure and its replay payload on the key that failed only", () => {
    const begin = beginFormSave(initialFormSave<Project>(), KEY_A, PROJECT_A)!;
    expect(formSaveFailed(begin.state, begin.requestId - 1, "stale")).toBe(
      begin.state,
    );
    const failed = formSaveFailed(
      begin.state,
      begin.requestId,
      "Error: storage quota",
    );
    expect(formSaveView(failed, KEY_A)).toEqual({
      busy: false,
      saved: false,
      error: "Error: storage quota",
      retry: PROJECT_A,
    });
    expect(formSaveView(failed, KEY_B)).toEqual({
      busy: false,
      saved: false,
      error: null,
      retry: null,
    });
    expect(retryFormSave(failed, KEY_B)).toBeNull();
    const retry = retryFormSave(failed, KEY_A)!;
    expect(retry.requestId).toBe(begin.requestId + 1);
    expect(retry.state.pending?.payload).toEqual(PROJECT_A);
    expect(formSaveView(retry.state, KEY_A)).toEqual({
      busy: true,
      saved: false,
      error: null,
      retry: null,
    });
  });

  it("clears this key's notice and failure on edit", () => {
    const saved = formSaveDone(
      beginFormSave(initialFormSave<Project>(), KEY_A, PROJECT_A)!.state,
      1,
    );
    const editedSaved = editFormSave(saved, KEY_A);
    expect(formSaveView(editedSaved, KEY_A).saved).toBe(false);
    expect(editFormSave(saved, KEY_B)).toBe(saved);

    const failed = formSaveFailed(
      beginFormSave(initialFormSave<Project>(), KEY_A, PROJECT_A)!.state,
      1,
      "Error: storage quota",
    );
    const editedFailure = editFormSave(failed, KEY_A);
    expect(editedFailure.failure).toBeNull();
    expect(retryFormSave(editedFailure, KEY_A)).toBeNull();
  });

  it("clears the notice and failure on a project switch while a save stays in flight", () => {
    const begin = beginFormSave(initialFormSave<Project>(), KEY_A, PROJECT_A)!;
    const reset = resetFormSave(begin.state);
    expect(reset.pending).toEqual(begin.state.pending);
    expect(reset.seq).toBe(begin.requestId);
    expect(formSaveView(reset, KEY_A)).toEqual({
      busy: true,
      saved: false,
      error: null,
      retry: null,
    });
    const done = formSaveDone(reset, begin.requestId);
    // The save landed for A after the switch; B's form shows no notice.
    expect(formSaveView(done, KEY_B).saved).toBe(false);
    expect(formSaveView(done, KEY_A).saved).toBe(true);
    // Switching back to A resets the notice before it can show again.
    expect(formSaveView(resetFormSave(done), KEY_A).saved).toBe(false);
  });

  it("ignores a stale completion after a newer save started", () => {
    const first = beginFormSave(initialFormSave<Project>(), KEY_A, PROJECT_A)!;
    const failed = formSaveFailed(first.state, first.requestId, "Error: down");
    const retry = retryFormSave(failed, KEY_A)!;
    expect(formSaveDone(retry.state, first.requestId)).toBe(retry.state);
    expect(formSaveFailed(retry.state, first.requestId, "stale")).toBe(
      retry.state,
    );
    const done = formSaveDone(retry.state, retry.requestId);
    expect(formSaveView(done, KEY_A).saved).toBe(true);
  });
});
