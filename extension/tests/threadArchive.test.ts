import { describe, expect, it } from "bun:test";
import {
  INITIAL_THREAD_ARCHIVE,
  beginThreadArchive,
  isThreadArchiveCurrent,
  threadArchiveDone,
  threadArchiveFailed,
  threadArchiveRow,
} from "../src/workspace/threadArchive";

describe("thread archive model", () => {
  it("starts with every row idle and no error", () => {
    expect(threadArchiveRow(INITIAL_THREAD_ARCHIVE, "t1")).toEqual({
      busy: false,
      archive: false,
      error: null,
    });
  });

  it("marks only the clicked row busy while its archive is in flight", () => {
    const first = beginThreadArchive(INITIAL_THREAD_ARCHIVE, "t1", true);
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(threadArchiveRow(first.state, "t1")).toEqual({
      busy: true,
      archive: true,
      error: null,
    });
    expect(threadArchiveRow(first.state, "t2")).toEqual({
      busy: false,
      archive: false,
      error: null,
    });
  });

  it("drops a repeat click on the row that is still working", () => {
    const first = beginThreadArchive(INITIAL_THREAD_ARCHIVE, "t1", true);
    const again = beginThreadArchive(first.state, "t1", true);
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isThreadArchiveCurrent(again.state, "t1", first.requestId!)).toBe(true);
  });

  it("starts another row while the first row is still working", () => {
    const first = beginThreadArchive(INITIAL_THREAD_ARCHIVE, "t1", true);
    const second = beginThreadArchive(first.state, "t2", false);
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(threadArchiveRow(second.state, "t1").busy).toBe(true);
    expect(threadArchiveRow(second.state, "t2").busy).toBe(true);
    expect(threadArchiveRow(second.state, "t2").archive).toBe(false);
  });

  it("clears only the settled row's spinner", () => {
    const first = beginThreadArchive(INITIAL_THREAD_ARCHIVE, "t1", true);
    const second = beginThreadArchive(first.state, "t2", true);
    const settled = threadArchiveDone(second.state, "t1", first.requestId!);
    expect(threadArchiveRow(settled, "t1").busy).toBe(false);
    expect(threadArchiveRow(settled, "t2").busy).toBe(true);
  });

  it("shows a failure under the failed row only and clears its spinner", () => {
    const first = beginThreadArchive(INITIAL_THREAD_ARCHIVE, "t1", true);
    const second = beginThreadArchive(first.state, "t2", true);
    const failed = threadArchiveFailed(
      second.state,
      "t1",
      first.requestId!,
      "The host is not reachable.",
    );
    expect(threadArchiveRow(failed, "t1")).toEqual({
      busy: false,
      archive: false,
      error: "The host is not reachable.",
    });
    expect(threadArchiveRow(failed, "t2")).toEqual({
      busy: true,
      archive: true,
      error: null,
    });
  });

  it("drops a stale reply before it clears the newer spinner or sets an error", () => {
    const first = beginThreadArchive(INITIAL_THREAD_ARCHIVE, "t1", true);
    const failed = threadArchiveFailed(
      first.state,
      "t1",
      first.requestId!,
      "old failure",
    );
    const retry = beginThreadArchive(failed, "t1", true);
    expect(retry.requestId).toBe(2);
    expect(threadArchiveDone(retry.state, "t1", 1)).toBe(retry.state);
    expect(
      threadArchiveFailed(retry.state, "t1", 1, "old failure"),
    ).toBe(retry.state);
    expect(threadArchiveRow(retry.state, "t1")).toEqual({
      busy: true,
      archive: true,
      error: null,
    });
  });

  it("clears the old failure when the row is retried", () => {
    const first = beginThreadArchive(INITIAL_THREAD_ARCHIVE, "t1", true);
    const failed = threadArchiveFailed(
      first.state,
      "t1",
      first.requestId!,
      "host failure",
    );
    const retry = beginThreadArchive(failed, "t1", true);
    expect(retry.requestId).toBe(2);
    expect(threadArchiveRow(retry.state, "t1")).toEqual({
      busy: true,
      archive: true,
      error: null,
    });
  });

  it("ignores replies for a row that has no request in flight", () => {
    const done = threadArchiveDone(INITIAL_THREAD_ARCHIVE, "t1", 1);
    expect(done).toBe(INITIAL_THREAD_ARCHIVE);
    const failed = threadArchiveFailed(
      INITIAL_THREAD_ARCHIVE,
      "t1",
      1,
      "late failure",
    );
    expect(failed).toBe(INITIAL_THREAD_ARCHIVE);
    expect(isThreadArchiveCurrent(INITIAL_THREAD_ARCHIVE, "t1", 1)).toBe(false);
  });
});
