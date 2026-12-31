import { describe, expect, it } from "bun:test";
import {
  INITIAL_LIST_LOAD,
  beginListLoad,
  clearListLoadError,
  isListLoadCurrent,
  listLoadFail,
  listLoadOk,
  listLoadView,
  resetListLoad,
  type ListLoadState,
} from "../src/workspace/listLoad";

function begin(state: ListLoadState) {
  return beginListLoad(state);
}

describe("list load model", () => {
  it("starts idle with no spinner, no error, and not loaded", () => {
    expect(listLoadView(INITIAL_LIST_LOAD)).toEqual({
      busy: false,
      loaded: false,
      error: null,
    });
  });

  it("loads the newest request with a spinner and settles ready", () => {
    const first = begin(INITIAL_LIST_LOAD);
    expect(first.requestId).toBe(1);
    expect(listLoadView(first.state)).toEqual({
      busy: true,
      loaded: false,
      error: null,
    });
    expect(isListLoadCurrent(first.state, first.requestId)).toBe(true);
    const ready = listLoadOk(first.state, first.requestId);
    expect(listLoadView(ready)).toEqual({
      busy: false,
      loaded: true,
      error: null,
    });
    expect(listLoadOk(ready, first.requestId)).toBe(ready);
  });

  it("drops a stale success before it paints or clears the newer spinner", () => {
    const first = begin(INITIAL_LIST_LOAD);
    const second = begin(first.state);
    expect(second.requestId).toBe(2);
    expect(isListLoadCurrent(second.state, first.requestId)).toBe(false);
    expect(listLoadOk(second.state, first.requestId)).toBe(second.state);
    expect(listLoadView(second.state)).toEqual({
      busy: true,
      loaded: false,
      error: null,
    });
  });

  it("drops a stale failure before it sets an error or clears the newer spinner", () => {
    const first = begin(INITIAL_LIST_LOAD);
    const second = begin(first.state);
    expect(listLoadFail(second.state, first.requestId, "old failure")).toBe(
      second.state,
    );
    expect(listLoadView(second.state)).toEqual({
      busy: true,
      loaded: false,
      error: null,
    });
  });

  it("keeps the newest success when an older request fails later", () => {
    const first = begin(INITIAL_LIST_LOAD);
    const second = begin(first.state);
    const ready = listLoadOk(second.state, second.requestId);
    expect(listLoadFail(ready, first.requestId, "old failure")).toBe(ready);
    expect(listLoadView(ready)).toEqual({
      busy: false,
      loaded: true,
      error: null,
    });
  });

  it("shows a plain failure and settles the first-load skeleton", () => {
    const first = begin(INITIAL_LIST_LOAD);
    const failed = listLoadFail(first.state, first.requestId, "host failure");
    expect(listLoadView(failed)).toEqual({
      busy: false,
      loaded: true,
      error: "host failure",
    });
    expect(listLoadOk(failed, first.requestId)).toBe(failed);
  });

  it("clears the old failure and keeps rows loaded while retrying", () => {
    const first = begin(INITIAL_LIST_LOAD);
    const failed = listLoadFail(first.state, first.requestId, "host failure");
    const retry = begin(failed);
    expect(retry.requestId).toBe(2);
    expect(listLoadView(retry.state)).toEqual({
      busy: true,
      loaded: true,
      error: null,
    });
  });

  it("keeps the loaded flag through a later refresh and failure", () => {
    const first = begin(INITIAL_LIST_LOAD);
    const ready = listLoadOk(first.state, first.requestId);
    const refresh = begin(ready);
    expect(listLoadView(refresh.state)).toEqual({
      busy: true,
      loaded: true,
      error: null,
    });
    const failed = listLoadFail(refresh.state, refresh.requestId, "down");
    expect(listLoadView(failed)).toEqual({
      busy: false,
      loaded: true,
      error: "down",
    });
  });

  it("clears a settled failure back to ready when rows are loaded", () => {
    const first = begin(INITIAL_LIST_LOAD);
    const failed = listLoadFail(first.state, first.requestId, "host failure");
    const cleared = clearListLoadError(failed);
    expect(listLoadView(cleared)).toEqual({
      busy: false,
      loaded: true,
      error: null,
    });
    expect(clearListLoadError(cleared)).toBe(cleared);
  });

  it("resets to idle while preserving the sequence", () => {
    const first = begin(INITIAL_LIST_LOAD);
    const second = begin(first.state);
    const reset = resetListLoad(second.state);
    expect(listLoadView(reset)).toEqual({
      busy: false,
      loaded: false,
      error: null,
    });
    expect(reset.seq).toBe(second.requestId);
    expect(resetListLoad(reset)).toBe(reset);
  });
});
