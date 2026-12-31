import { describe, expect, it } from "bun:test";
import {
  INITIAL_SESSION_LOAD,
  beginSessionImport,
  beginSessionList,
  closeSessionResume,
  isSessionImportCurrent,
  isSessionListCurrent,
  openSessionResume,
  sessionImportDone,
  sessionImportFailed,
  sessionKey,
  sessionListFailed,
  sessionListLoaded,
  sessionLoadView,
  type SessionLoadState,
} from "../src/workspace/sessionLoad";

const ROW_A = "claude:a";
const ROW_B = "claude:b";

function beginList(state: SessionLoadState) {
  return beginSessionList(state);
}

function beginImport(state: SessionLoadState, key: string, fromResume = false) {
  const next = beginSessionImport(state, key, fromResume);
  if (!next) throw new Error("import did not start");
  return next;
}

describe("session load model", () => {
  it("starts idle with no list spinner, no error, and the resume panel closed", () => {
    expect(sessionLoadView(INITIAL_SESSION_LOAD)).toEqual({
      listBusy: false,
      listReady: false,
      listError: null,
      importingKey: null,
      importErrorKey: null,
      importError: null,
      resumeOpen: false,
    });
  });

  it("keys a session by provider and native id", () => {
    expect(sessionKey({ provider: "codex", native_session_id: "abc" })).toBe(
      "codex:abc",
    );
  });

  it("loads the list with a spinner and settles ready", () => {
    const begin = beginList(INITIAL_SESSION_LOAD);
    expect(begin.requestId).toBe(1);
    expect(sessionLoadView(begin.state)).toMatchObject({
      listBusy: true,
      listReady: false,
      listError: null,
    });
    expect(isSessionListCurrent(begin.state, begin.requestId)).toBe(true);
    const ready = sessionListLoaded(begin.state, begin.requestId);
    expect(sessionLoadView(ready)).toMatchObject({
      listBusy: false,
      listReady: true,
      listError: null,
    });
    expect(sessionListLoaded(ready, begin.requestId)).toBe(ready);
  });

  it("drops a stale list reply and never clears the newer spinner", () => {
    const first = beginList(INITIAL_SESSION_LOAD);
    const second = beginList(first.state);
    expect(second.requestId).toBe(2);
    expect(isSessionListCurrent(second.state, first.requestId)).toBe(false);
    expect(sessionListLoaded(second.state, first.requestId)).toBe(second.state);
    expect(sessionListFailed(second.state, first.requestId, "old failure")).toBe(
      second.state,
    );
    expect(sessionLoadView(second.state)).toMatchObject({
      listBusy: true,
      listError: null,
    });
  });

  it("shows a plain list failure inline and clears the spinner", () => {
    const begin = beginList(INITIAL_SESSION_LOAD);
    const failed = sessionListFailed(begin.state, begin.requestId, "host failure");
    expect(sessionLoadView(failed)).toEqual({
      listBusy: false,
      listReady: false,
      listError: "host failure",
      importingKey: null,
      importErrorKey: null,
      importError: null,
      resumeOpen: false,
    });
    expect(sessionListLoaded(failed, begin.requestId)).toBe(failed);
  });

  it("clears the list failure and reloads on retry", () => {
    const begin = beginList(INITIAL_SESSION_LOAD);
    const failed = sessionListFailed(begin.state, begin.requestId, "host failure");
    const retry = beginList(failed);
    expect(retry.requestId).toBe(2);
    expect(sessionLoadView(retry.state)).toMatchObject({
      listBusy: true,
      listError: null,
    });
  });

  it("shows an importing row spinner and clears it when the import lands", () => {
    const begin = beginImport(INITIAL_SESSION_LOAD, ROW_A);
    expect(begin.requestId).toBe(1);
    expect(sessionLoadView(begin.state)).toMatchObject({
      importingKey: ROW_A,
      importErrorKey: null,
      importError: null,
    });
    expect(isSessionImportCurrent(begin.state, begin.requestId)).toBe(true);
    const done = sessionImportDone(begin.state, begin.requestId);
    expect(sessionLoadView(done)).toEqual({
      listBusy: false,
      listReady: false,
      listError: null,
      importingKey: null,
      importErrorKey: null,
      importError: null,
      resumeOpen: false,
    });
    expect(sessionImportDone(done, begin.requestId)).toBe(done);
  });

  it("ignores a repeat click on the row that is already importing", () => {
    const begin = beginImport(INITIAL_SESSION_LOAD, ROW_A);
    expect(beginSessionImport(begin.state, ROW_A, false)).toBeNull();
    expect(sessionLoadView(begin.state).importingKey).toBe(ROW_A);
  });

  it("supersedes an in-flight import when another row is clicked", () => {
    const first = beginImport(INITIAL_SESSION_LOAD, ROW_A);
    const second = beginImport(first.state, ROW_B);
    expect(second.requestId).toBe(2);
    expect(sessionLoadView(second.state).importingKey).toBe(ROW_B);
    expect(isSessionImportCurrent(second.state, first.requestId)).toBe(false);
    expect(sessionImportDone(second.state, first.requestId)).toBe(second.state);
    expect(sessionImportFailed(second.state, first.requestId, "old")).toBe(
      second.state,
    );
    expect(sessionLoadView(second.state)).toMatchObject({
      importingKey: ROW_B,
      importError: null,
    });
  });

  it("shows an import failure inline for its own row with a retry", () => {
    const begin = beginImport(INITIAL_SESSION_LOAD, ROW_A);
    const failed = sessionImportFailed(begin.state, begin.requestId, "host failure");
    expect(sessionLoadView(failed)).toMatchObject({
      importingKey: null,
      importErrorKey: ROW_A,
      importError: "host failure",
    });
    expect(sessionImportDone(failed, begin.requestId)).toBe(failed);
    const retry = beginImport(failed, ROW_A);
    expect(retry.requestId).toBe(2);
    expect(sessionLoadView(retry.state)).toMatchObject({
      importingKey: ROW_A,
      importErrorKey: null,
      importError: null,
    });
  });

  it("keeps the import spinner through a list load and its failure", () => {
    const importing = beginImport(INITIAL_SESSION_LOAD, ROW_A);
    const list = beginList(importing.state);
    expect(sessionLoadView(list.state)).toMatchObject({
      listBusy: true,
      importingKey: ROW_A,
    });
    const listFailed = sessionListFailed(list.state, list.requestId, "list down");
    expect(sessionLoadView(listFailed)).toMatchObject({
      listBusy: false,
      listError: "list down",
      importingKey: ROW_A,
    });
    expect(sessionLoadView(sessionListLoaded(list.state, list.requestId))).toMatchObject(
      { listReady: true, importingKey: ROW_A },
    );
  });

  it("keeps the list spinner and rows untouched while an import starts and fails", () => {
    const list = beginList(INITIAL_SESSION_LOAD);
    const importing = beginImport(list.state, ROW_A);
    expect(sessionLoadView(importing.state)).toMatchObject({
      listBusy: true,
      importingKey: ROW_A,
    });
    const failed = sessionImportFailed(importing.state, importing.requestId, "down");
    expect(sessionLoadView(failed)).toMatchObject({
      listBusy: true,
      importErrorKey: ROW_A,
      importError: "down",
    });
  });

  it("opens and closes the resume panel with a fresh generation", () => {
    const opened = openSessionResume(INITIAL_SESSION_LOAD);
    expect(sessionLoadView(opened).resumeOpen).toBe(true);
    expect(opened.resume.seq).toBe(1);
    const closed = closeSessionResume(opened);
    expect(sessionLoadView(closed).resumeOpen).toBe(false);
    expect(closed.resume.seq).toBe(2);
    expect(closeSessionResume(closed)).toBe(closed);
  });

  it("closes the resume panel when its own import lands", () => {
    const opened = openSessionResume(INITIAL_SESSION_LOAD);
    const begin = beginImport(opened, ROW_A, true);
    const done = sessionImportDone(begin.state, begin.requestId);
    expect(sessionLoadView(done)).toMatchObject({
      resumeOpen: false,
      importingKey: null,
    });
  });

  it("keeps a reopened resume panel open when an older import lands", () => {
    const opened = openSessionResume(INITIAL_SESSION_LOAD);
    const begin = beginImport(opened, ROW_A, true);
    const closed = closeSessionResume(begin.state);
    const reopened = openSessionResume(closed);
    expect(reopened.resume.seq).toBe(3);
    const done = sessionImportDone(reopened, begin.requestId);
    expect(sessionLoadView(done)).toMatchObject({
      resumeOpen: true,
      importingKey: null,
    });
  });

  it("leaves the resume panel alone when the import came from the Agents panel", () => {
    const opened = openSessionResume(INITIAL_SESSION_LOAD);
    const begin = beginImport(opened, ROW_A, false);
    const done = sessionImportDone(begin.state, begin.requestId);
    expect(sessionLoadView(done).resumeOpen).toBe(true);
  });

  it("keeps the resume panel open when its import fails", () => {
    const opened = openSessionResume(INITIAL_SESSION_LOAD);
    const begin = beginImport(opened, ROW_A, true);
    const failed = sessionImportFailed(begin.state, begin.requestId, "down");
    expect(sessionLoadView(failed)).toMatchObject({
      resumeOpen: true,
      importErrorKey: ROW_A,
    });
  });
});
