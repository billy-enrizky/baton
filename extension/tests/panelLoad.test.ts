import { describe, expect, it } from "bun:test";
import {
  INITIAL_PANEL_LOAD,
  beginPanelLoad,
  cancelPanelLoad,
  clearPanelLoadError,
  isPanelLoadCurrent,
  panelLoadFail,
  panelLoadKey,
  panelLoadOk,
  panelLoadView,
  resetPanelLoad,
  type PanelLoadState,
} from "../src/workspace/panelLoad";

const KEY_A = panelLoadKey("thread-a", "");
const KEY_B = panelLoadKey("thread-b", "");

function begin(state: PanelLoadState, key: string) {
  return beginPanelLoad(state, key);
}

describe("panel load model", () => {
  it("keys threads by id and falls back to a trimmed cwd or default", () => {
    expect(panelLoadKey("thread-a", "/ignored")).toBe("thread:thread-a");
    expect(panelLoadKey(null, "  /repo  ")).toBe("cwd:/repo");
    expect(panelLoadKey(undefined, "")).toBe("default");
  });

  it("starts idle and needs a load without showing a loading line", () => {
    const view = panelLoadView(INITIAL_PANEL_LOAD, KEY_A);
    expect(view).toEqual({
      busy: false,
      settled: false,
      ready: false,
      error: null,
      loading: false,
      needsLoad: true,
    });
  });

  it("shows a loading line and busy spinner while the first request runs", () => {
    const start = begin(INITIAL_PANEL_LOAD, KEY_A);
    expect(start.requestId).toBe(1);
    expect(start.state.phase).toBe("loading");
    expect(panelLoadView(start.state, KEY_A)).toEqual({
      busy: true,
      settled: false,
      ready: false,
      error: null,
      loading: true,
      needsLoad: false,
    });
  });

  it("settles ready on the newest reply and keeps the payload key", () => {
    const start = begin(INITIAL_PANEL_LOAD, KEY_A);
    const state = panelLoadOk(start.state, start.requestId);
    expect(state).toMatchObject({
      phase: "ready",
      pendingKey: null,
      settledKey: KEY_A,
      settledOk: true,
      loadedKey: KEY_A,
      error: null,
    });
    expect(panelLoadView(state, KEY_A)).toEqual({
      busy: false,
      settled: true,
      ready: true,
      error: null,
      loading: false,
      needsLoad: false,
    });
  });

  it("ignores a duplicate ok after the request settled", () => {
    const start = begin(INITIAL_PANEL_LOAD, KEY_A);
    const done = panelLoadOk(start.state, start.requestId);
    expect(panelLoadOk(done, start.requestId)).toBe(done);
  });

  it("drops a stale ok from an older request after a newer begin", () => {
    const first = begin(INITIAL_PANEL_LOAD, KEY_A);
    const second = begin(first.state, KEY_B);
    expect(isPanelLoadCurrent(second.state, first.requestId)).toBe(false);
    const afterStale = panelLoadOk(second.state, first.requestId);
    expect(afterStale).toBe(second.state);
    expect(afterStale.pendingKey).toBe(KEY_B);
    expect(panelLoadView(afterStale, KEY_B).busy).toBe(true);
    expect(panelLoadView(afterStale, KEY_B).ready).toBe(false);
  });

  it("drops a stale failure without clearing the newer spinner or painting an error", () => {
    const first = begin(INITIAL_PANEL_LOAD, KEY_A);
    const second = begin(first.state, KEY_B);
    const afterStale = panelLoadFail(second.state, first.requestId, "stale timeout");
    expect(afterStale).toBe(second.state);
    expect(afterStale.phase).toBe("loading");
    expect(afterStale.error).toBeNull();
    expect(panelLoadView(afterStale, KEY_B)).toMatchObject({
      busy: true,
      error: null,
      loading: true,
    });
  });

  it("hides the previous thread's data while the new thread loads", () => {
    const loadedA = panelLoadOk(begin(INITIAL_PANEL_LOAD, KEY_A).state, 1);
    expect(panelLoadView(loadedA, KEY_A).ready).toBe(true);
    const switched = panelLoadView(loadedA, KEY_B);
    expect(switched).toEqual({
      busy: false,
      settled: false,
      ready: false,
      error: null,
      loading: true,
      needsLoad: true,
    });
    const loadingB = begin(loadedA, KEY_B);
    const whileB = panelLoadView(loadingB.state, KEY_B);
    expect(whileB).toEqual({
      busy: true,
      settled: false,
      ready: false,
      error: null,
      loading: true,
      needsLoad: false,
    });
    expect(panelLoadView(loadingB.state, KEY_A).ready).toBe(true);
  });

  it("keeps loaded data on screen while the same key refreshes", () => {
    const loaded = panelLoadOk(begin(INITIAL_PANEL_LOAD, KEY_A).state, 1);
    const refresh = begin(loaded, KEY_A);
    expect(refresh.requestId).toBe(2);
    expect(panelLoadView(refresh.state, KEY_A)).toEqual({
      busy: true,
      settled: true,
      ready: true,
      error: null,
      loading: false,
      needsLoad: false,
    });
  });

  it("scopes an error to its key and stops auto-loading until a manual retry", () => {
    const start = begin(INITIAL_PANEL_LOAD, KEY_A);
    const failed = panelLoadFail(start.state, start.requestId, "timeout");
    expect(panelLoadView(failed, KEY_A)).toEqual({
      busy: false,
      settled: true,
      ready: false,
      error: "timeout",
      loading: false,
      needsLoad: false,
    });
    expect(panelLoadView(failed, KEY_B)).toEqual({
      busy: false,
      settled: false,
      ready: false,
      error: null,
      loading: true,
      needsLoad: true,
    });
  });

  it("keeps prior data and the error line when a refresh fails", () => {
    const loaded = panelLoadOk(begin(INITIAL_PANEL_LOAD, KEY_A).state, 1);
    const refresh = begin(loaded, KEY_A);
    const failed = panelLoadFail(refresh.state, refresh.requestId, "timeout");
    expect(panelLoadView(failed, KEY_A)).toEqual({
      busy: false,
      settled: true,
      ready: true,
      error: "timeout",
      loading: false,
      needsLoad: false,
    });
    expect(failed.loadedKey).toBe(KEY_A);
  });

  it("cancels a request whose key is no longer current and rejects its late reply", () => {
    const start = begin(INITIAL_PANEL_LOAD, KEY_A);
    const cancelled = cancelPanelLoad(start.state, start.requestId);
    expect(cancelled).toMatchObject({
      phase: "idle",
      pendingKey: null,
      settledKey: null,
      loadedKey: null,
      seq: start.requestId,
    });
    expect(panelLoadOk(cancelled, start.requestId)).toBe(cancelled);
    expect(isPanelLoadCurrent(cancelled, start.requestId)).toBe(false);
    expect(panelLoadView(cancelled, KEY_A).needsLoad).toBe(true);
  });

  it("cancelling a superseded-key request restores the loaded key", () => {
    const loaded = panelLoadOk(begin(INITIAL_PANEL_LOAD, KEY_A).state, 1);
    const startB = begin(loaded, KEY_B);
    const cancelled = cancelPanelLoad(startB.state, startB.requestId);
    expect(cancelled).toMatchObject({
      phase: "ready",
      pendingKey: null,
      settledKey: KEY_A,
      settledOk: true,
      loadedKey: KEY_A,
      error: null,
    });
    expect(panelLoadView(cancelled, KEY_A)).toEqual({
      busy: false,
      settled: true,
      ready: true,
      error: null,
      loading: false,
      needsLoad: false,
    });
    expect(panelLoadOk(cancelled, startB.requestId)).toBe(cancelled);
  });

  it("keeps busy scoped to the key whose request is in flight", () => {
    const startA = begin(INITIAL_PANEL_LOAD, KEY_A);
    expect(panelLoadView(startA.state, KEY_A).busy).toBe(true);
    expect(panelLoadView(startA.state, KEY_B)).toEqual({
      busy: false,
      settled: false,
      ready: false,
      error: null,
      loading: true,
      needsLoad: true,
    });
  });

  it("clears a failure without losing a payload loaded for the same key", () => {
    const loaded = panelLoadOk(begin(INITIAL_PANEL_LOAD, KEY_A).state, 1);
    const failed = panelLoadFail(begin(loaded, KEY_A).state, 2, "timeout");
    expect(panelLoadView(failed, KEY_A).error).toBe("timeout");
    const cleared = clearPanelLoadError(failed);
    expect(cleared).toMatchObject({
      phase: "ready",
      settledKey: KEY_A,
      settledOk: true,
      loadedKey: KEY_A,
      error: null,
    });
    expect(panelLoadView(cleared, KEY_A)).toEqual({
      busy: false,
      settled: true,
      ready: true,
      error: null,
      loading: false,
      needsLoad: false,
    });
  });

  it("clears a first failure back to idle so the key can load again", () => {
    const failed = panelLoadFail(begin(INITIAL_PANEL_LOAD, KEY_A).state, 1, "timeout");
    const cleared = clearPanelLoadError(failed);
    expect(cleared).toMatchObject({
      phase: "idle",
      pendingKey: null,
      settledKey: null,
      loadedKey: null,
      error: null,
      seq: 1,
    });
    expect(panelLoadView(cleared, KEY_A).needsLoad).toBe(true);
    expect(clearPanelLoadError(cleared)).toBe(cleared);
  });

  it("reset clears loaded and settled keys while keeping the sequence guard", () => {
    const loaded = panelLoadOk(begin(INITIAL_PANEL_LOAD, KEY_A).state, 1);
    const reset = resetPanelLoad(loaded);
    expect(reset).toMatchObject({
      phase: "idle",
      pendingKey: null,
      settledKey: null,
      loadedKey: null,
      seq: 1,
    });
    expect(panelLoadOk(reset, 1)).toBe(reset);
    expect(resetPanelLoad(reset)).toBe(reset);
  });

  it("keeps only the newest key when a switch lands mid-request and the old reply arrives later", () => {
    const startA = begin(INITIAL_PANEL_LOAD, KEY_A);
    const startB = begin(startA.state, KEY_B);
    const afterOldOk = panelLoadOk(startB.state, startA.requestId);
    const afterOldFail = panelLoadFail(afterOldOk, startA.requestId, "timeout");
    expect(afterOldFail).toBe(startB.state);
    expect(panelLoadView(afterOldFail, KEY_B).busy).toBe(true);
    const done = panelLoadOk(afterOldFail, startB.requestId);
    expect(panelLoadView(done, KEY_B).ready).toBe(true);
    expect(panelLoadView(done, KEY_B).error).toBeNull();
  });

  it("a second begin for the same key supersedes the first without flipping ready", () => {
    const first = begin(INITIAL_PANEL_LOAD, KEY_A);
    const second = begin(first.state, KEY_A);
    expect(second.requestId).toBe(first.requestId + 1);
    const stale = panelLoadOk(second.state, first.requestId);
    expect(stale).toBe(second.state);
    const done = panelLoadOk(stale, second.requestId);
    expect(panelLoadView(done, KEY_A).ready).toBe(true);
  });

  it("holds the model invariants across a superseded load, failure, retry, and switch", () => {
    let state: PanelLoadState = INITIAL_PANEL_LOAD;
    const assertView = (key: string) => {
      const view = panelLoadView(state, key);
      if (view.busy) {
        expect(state.phase).toBe("loading");
        expect(state.pendingKey).toBe(key);
      }
      if (view.ready) expect(state.loadedKey).toBe(key);
      if (view.error !== null) {
        expect(state.phase).toBe("error");
        expect(state.settledKey).toBe(key);
        expect(state.settledOk).toBe(false);
      }
      expect(view.loading && view.ready).toBe(false);
    };

    const a1 = begin(state, KEY_A);
    state = a1.state;
    assertView(KEY_A);
    const b1 = begin(state, KEY_B);
    state = b1.state;
    assertView(KEY_B);
    state = panelLoadFail(state, a1.requestId, "stale");
    assertView(KEY_B);
    expect(panelLoadView(state, KEY_B).busy).toBe(true);
    state = panelLoadOk(state, b1.requestId);
    assertView(KEY_B);
    expect(panelLoadView(state, KEY_B).ready).toBe(true);
    const b2 = begin(state, KEY_B);
    state = b2.state;
    assertView(KEY_B);
    state = panelLoadFail(state, b2.requestId, "timeout");
    assertView(KEY_B);
    expect(panelLoadView(state, KEY_B).ready).toBe(true);
    expect(panelLoadView(state, KEY_B).error).toBe("timeout");
    const b3 = begin(state, KEY_B);
    state = b3.state;
    assertView(KEY_B);
    state = panelLoadOk(state, b3.requestId);
    assertView(KEY_B);
    expect(panelLoadView(state, KEY_B).error).toBeNull();
  });
});
