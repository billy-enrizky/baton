import { describe, expect, it } from "bun:test";
import {
  INITIAL_FILE_CREATE,
  INITIAL_FILE_EDITOR,
  beginFileCreate,
  beginFileEdit,
  beginFileSave,
  cancelFileDelete,
  cancelFileEdit,
  closeFileCreate,
  closeFileEditor,
  confirmFileDelete,
  fileCreateDone,
  fileCreateFailed,
  fileCreateView,
  fileDeleteDone,
  fileDeleteFailed,
  fileEditorEditable,
  fileEditorView,
  fileSaveDone,
  fileSaveFailed,
  openFileCreate,
  openFileEditor,
  promptFileDelete,
  resetFileCreate,
  updateFileCreatePath,
  updateFileDraft,
  type FileEditorState,
} from "../src/workspace/fileEdit";

function opened(
  text = "one\n",
  sha256: string | null = "a".repeat(64),
  editable = true,
): FileEditorState {
  return openFileEditor(INITIAL_FILE_EDITOR, {
    path: "notes.txt",
    text,
    sha256,
    editable,
  });
}

describe("file editor model", () => {
  it("starts closed and read-only with no spinner", () => {
    expect(INITIAL_FILE_EDITOR).toMatchObject({
      path: null,
      sha256: null,
      phase: "view",
      error: null,
    });
    expect(fileEditorEditable(INITIAL_FILE_EDITOR)).toBe(false);
    expect(fileEditorView(INITIAL_FILE_EDITOR)).toEqual({
      editable: false,
      deletable: false,
      editing: false,
      saving: false,
      saveError: false,
      confirmingDelete: false,
      deleting: false,
      deleteError: false,
      busy: false,
      draft: "",
      error: null,
    });
  });

  it("opens a preview in view mode with its text and revision", () => {
    const state = opened();
    expect(state).toMatchObject({
      path: "notes.txt",
      sha256: "a".repeat(64),
      phase: "view",
      baseline: "one\n",
      draft: "one\n",
      seq: 1,
    });
    expect(fileEditorEditable(state)).toBe(true);
    expect(fileEditorView(state).editing).toBe(false);
  });

  it("keeps a truncated or binary preview read-only with no revision", () => {
    const state = openFileEditor(INITIAL_FILE_EDITOR, {
      path: "big.txt",
      text: "head",
      sha256: null,
      editable: false,
    });
    expect(fileEditorEditable(state)).toBe(false);
    expect(fileEditorView(state).deletable).toBe(false);
    expect(beginFileEdit(state)).toBe(state);
    expect(promptFileDelete(state)).toBe(state);

    const image = openFileEditor(INITIAL_FILE_EDITOR, {
      path: "pixel.png",
      text: "",
      sha256: "b".repeat(64),
      editable: false,
    });
    expect(beginFileEdit(image)).toBe(image);
    expect(fileEditorView(image)).toMatchObject({ editable: false, deletable: true });
    expect(promptFileDelete(image).phase).toBe("confirm-delete");
  });

  it("edits, updates the draft, and cancels back to the opened text", () => {
    const state = opened();
    const editing = beginFileEdit(state);
    expect(editing.phase).toBe("editing");
    const changed = updateFileDraft(editing, "two\n");
    expect(changed.draft).toBe("two\n");
    expect(fileEditorView(changed)).toMatchObject({ editing: true, draft: "two\n" });
    const cancelled = cancelFileEdit(changed);
    expect(cancelled).toMatchObject({ phase: "view", draft: "one\n", error: null });
  });

  it("drops a second save while the first is in flight", () => {
    const editing = beginFileEdit(opened());
    const first = beginFileSave(editing);
    expect(first).not.toBeNull();
    expect(first?.request).toMatchObject({
      path: "notes.txt",
      sha256: "a".repeat(64),
      text: "one\n",
    });
    expect(fileEditorView(first!.state)).toMatchObject({ saving: true, busy: true });
    expect(beginFileSave(first!.state)).toBeNull();
  });

  it("applies the newest save and ignores a stale save reply", () => {
    const editing = beginFileEdit(opened());
    const first = beginFileSave(editing)!;
    expect(beginFileSave(first.state)).toBeNull();
    expect(cancelFileEdit(first.state)).toBe(first.state);
    const saved = fileSaveDone(first.state, first.request, "saved\n", "b".repeat(64));
    expect(saved).toMatchObject({
      phase: "view",
      baseline: "saved\n",
      draft: "saved\n",
      sha256: "b".repeat(64),
    });
    expect(fileSaveDone(saved, first.request, "stale\n", "c".repeat(64))).toBe(saved);
  });

  it("keeps the draft and shows the plain error after a failed save", () => {
    const editing = updateFileDraft(beginFileEdit(opened()), "two\n");
    const save = beginFileSave(editing)!;
    const failed = fileSaveFailed(save.state, save.request, "this file changed on disk");
    expect(failed).toMatchObject({
      phase: "save-error",
      draft: "two\n",
      error: "this file changed on disk",
    });
    expect(fileEditorView(failed)).toMatchObject({
      editing: true,
      saving: false,
      draft: "two\n",
      error: "this file changed on disk",
    });
    const retried = updateFileDraft(failed, "three\n");
    expect(retried).toMatchObject({ phase: "editing", draft: "three\n", error: null });
    expect(beginFileSave(failed)).not.toBeNull();
  });

  it("drops a save reply from an earlier preview after another file opens", () => {
    const editing = beginFileEdit(opened());
    const save = beginFileSave(editing)!;
    const other = openFileEditor(save.state, {
      path: "other.txt",
      text: "other\n",
      sha256: "d".repeat(64),
      editable: true,
    });
    expect(fileSaveDone(other, save.request, "late\n", "e".repeat(64))).toBe(other);
    expect(fileSaveFailed(other, save.request, "late error")).toBe(other);
    expect(other).toMatchObject({ path: "other.txt", phase: "view", draft: "other\n" });
  });

  it("drops a save or delete reply after the preview closes", () => {
    const editing = beginFileEdit(opened());
    const save = beginFileSave(editing)!;
    const closed = closeFileEditor(save.state);
    expect(closed.path).toBeNull();
    expect(fileSaveDone(closed, save.request, "late\n", "f".repeat(64))).toBe(closed);
    const confirming = promptFileDelete(opened());
    const deleting = confirmFileDelete(confirming)!;
    const closedAgain = closeFileEditor(deleting.state);
    expect(fileDeleteDone(closedAgain, deleting.request)).toBe(closedAgain);
  });

  it("asks for confirmation before deleting and ignores a second confirm", () => {
    const state = opened();
    const confirming = promptFileDelete(state);
    expect(confirming.phase).toBe("confirm-delete");
    expect(fileEditorView(confirming)).toMatchObject({
      confirmingDelete: true,
      deleting: false,
      busy: false,
    });
    expect(cancelFileDelete(confirming).phase).toBe("view");
    const deleting = confirmFileDelete(confirming)!;
    expect(fileEditorView(deleting.state)).toMatchObject({ deleting: true, busy: true });
    expect(confirmFileDelete(deleting.state)).toBeNull();
  });

  it("keeps the preview open with the plain error after a failed delete", () => {
    const deleting = confirmFileDelete(promptFileDelete(opened()))!;
    const failed = fileDeleteFailed(
      deleting.state,
      deleting.request,
      "this file changed on disk",
    );
    expect(failed).toMatchObject({
      path: "notes.txt",
      phase: "delete-error",
      error: "this file changed on disk",
    });
    expect(cancelFileDelete(failed)).toMatchObject({ phase: "view", error: null });
    expect(promptFileDelete(failed).phase).toBe("confirm-delete");
  });

  it("closes the preview when its own delete lands and ignores a stale delete", () => {
    const first = confirmFileDelete(promptFileDelete(opened()))!;
    const done = fileDeleteDone(first.state, first.request);
    expect(done.path).toBeNull();
    expect(done.phase).toBe("view");
    expect(done.seq).toBe(first.state.seq + 1);

    const other = opened();
    expect(fileDeleteDone(other, first.request)).toBe(other);
    expect(fileDeleteFailed(other, first.request, "late error")).toBe(other);
  });
});

describe("new file form model", () => {
  it("starts closed", () => {
    expect(fileCreateView(INITIAL_FILE_CREATE)).toEqual({
      open: false,
      creating: false,
      path: "",
      error: null,
    });
  });

  it("opens into editing, updates the path, and refuses an empty path", () => {
    const open = openFileCreate(INITIAL_FILE_CREATE);
    expect(open.phase).toBe("editing");
    expect(fileCreateView(open).open).toBe(true);
    expect(beginFileCreate(open)).toBeNull();
    const typed = updateFileCreatePath(open, "src/notes.md");
    expect(fileCreateView(typed)).toMatchObject({ open: true, path: "src/notes.md" });
    expect(beginFileCreate(typed)?.request.path).toBe("src/notes.md");
  });

  it("drops a second create while the first is in flight", () => {
    const typed = updateFileCreatePath(openFileCreate(INITIAL_FILE_CREATE), "notes.txt");
    const first = beginFileCreate(typed)!;
    expect(fileCreateView(first.state)).toMatchObject({ open: true, creating: true });
    expect(beginFileCreate(first.state)).toBeNull();
  });

  it("keeps the typed path and error after a failed create and allows a retry", () => {
    const typed = updateFileCreatePath(openFileCreate(INITIAL_FILE_CREATE), "notes.txt");
    const begin = beginFileCreate(typed)!;
    const failed = fileCreateFailed(begin.state, begin.request, "a file already exists at notes.txt");
    expect(fileCreateView(failed)).toEqual({
      open: true,
      creating: false,
      path: "notes.txt",
      error: "a file already exists at notes.txt",
    });
    expect(beginFileCreate(failed)).not.toBeNull();
    expect(updateFileCreatePath(failed, "other.txt")).toMatchObject({
      phase: "editing",
      path: "other.txt",
      error: null,
    });
  });

  it("closes only for its own create reply and ignores a stale reply", () => {
    const typed = updateFileCreatePath(openFileCreate(INITIAL_FILE_CREATE), "notes.txt");
    const begin = beginFileCreate(typed)!;
    expect(closeFileCreate(begin.state)).toBe(begin.state);
    const done = fileCreateDone(begin.state, begin.request);
    expect(done.phase).toBe("closed");
    expect(done.seq).toBe(begin.state.seq + 1);
    expect(fileCreateView(done).open).toBe(false);
    expect(fileCreateDone(done, begin.request)).toBe(done);
    expect(fileCreateFailed(done, begin.request, "late")).toBe(done);

    const reopened = openFileCreate(done);
    expect(fileCreateDone(reopened, begin.request)).toBe(reopened);
  });

  it("drops an in-flight create reply when the project switches", () => {
    const typed = updateFileCreatePath(openFileCreate(INITIAL_FILE_CREATE), "notes.txt");
    const begin = beginFileCreate(typed)!;
    const reset = resetFileCreate(begin.state);
    expect(reset.phase).toBe("closed");
    expect(reset.seq).toBe(begin.state.seq + 1);
    expect(fileCreateDone(reset, begin.request)).toBe(reset);
  });

  it("closes a failed form and drops a late reply for it", () => {
    const typed = updateFileCreatePath(openFileCreate(INITIAL_FILE_CREATE), "notes.txt");
    const begin = beginFileCreate(typed)!;
    const failed = fileCreateFailed(begin.state, begin.request, "nope");
    const closed = closeFileCreate(failed);
    expect(closed.phase).toBe("closed");
    expect(closeFileCreate(closed)).toBe(closed);
    expect(fileCreateDone(closed, begin.request)).toBe(closed);
  });
});
