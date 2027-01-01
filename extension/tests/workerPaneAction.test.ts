import { describe, expect, it } from "bun:test";
import {
  INITIAL_WORKER_PANE_ACTION,
  beginWorkerPaneAction,
  clearWorkerPaneActionFailure,
  isWorkerPaneActionCurrent,
  resetWorkerPaneActions,
  retryWorkerPaneAction,
  workerPaneActionDone,
  workerPaneActionFailed,
  workerPaneActionView,
  workerPanePayloadInScope,
  type WorkerPanePayload,
} from "../src/workspace/workerPaneAction";

const IDLE = {
  busy: false,
  error: null,
  retryPayload: null,
};

const keep = (taskId = "task-1"): WorkerPanePayload => ({
  kind: "keep",
  taskId,
});

const stop = (
  idempotencyKey = "stop-key",
  threadId = "thread-1",
): WorkerPanePayload => ({
  kind: "stop",
  threadId,
  idempotencyKey,
});

const send = (
  text = "Also cover the UK VAT rate",
  idempotencyKey = "send-key",
  threadId = "thread-1",
  running = false,
): WorkerPanePayload => ({
  kind: "send",
  threadId,
  text,
  running,
  idempotencyKey,
});

describe("worker pane action model", () => {
  it("starts with every action idle and no error", () => {
    expect(workerPaneActionView(INITIAL_WORKER_PANE_ACTION, "keep")).toEqual(
      IDLE,
    );
    expect(workerPaneActionView(INITIAL_WORKER_PANE_ACTION, "stop")).toEqual(
      IDLE,
    );
    expect(workerPaneActionView(INITIAL_WORKER_PANE_ACTION, "send")).toEqual(
      IDLE,
    );
  });

  it("marks only the clicked action busy", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    expect(first.started).toBe(true);
    expect(first.requestId).toBe(1);
    expect(workerPaneActionView(first.state, "keep")).toEqual({
      busy: true,
      error: null,
      retryPayload: null,
    });
    expect(workerPaneActionView(first.state, "stop")).toEqual(IDLE);
    expect(workerPaneActionView(first.state, "send")).toEqual(IDLE);
  });

  it("drops a repeat click on the action that is still working", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    const again = beginWorkerPaneAction(first.state, keep("other-task"));
    expect(again.started).toBe(false);
    expect(again.requestId).toBeNull();
    expect(again.state).toBe(first.state);
    expect(isWorkerPaneActionCurrent(again.state, "keep", first.requestId!)).toBe(
      true,
    );
  });

  it("lets another action start while the first is working", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    const second = beginWorkerPaneAction(first.state, send());
    expect(second.started).toBe(true);
    expect(second.requestId).toBe(2);
    expect(workerPaneActionView(second.state, "keep").busy).toBe(true);
    expect(workerPaneActionView(second.state, "send").busy).toBe(true);
    expect(workerPaneActionView(second.state, "stop")).toEqual(IDLE);
  });

  it("clears only the settled action's spinner", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    const second = beginWorkerPaneAction(first.state, send());
    const settled = workerPaneActionDone(
      second.state,
      "keep",
      first.requestId!,
    );
    expect(workerPaneActionView(settled, "keep").busy).toBe(false);
    expect(workerPaneActionView(settled, "send").busy).toBe(true);
  });

  it("ignores a stale success for an older request id", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    const retried = retryWorkerPaneAction(
      workerPaneActionFailed(
        first.state,
        "keep",
        first.requestId!,
        "Baton Helper is not responding.",
      ),
      "keep",
    )!;
    const stale = workerPaneActionDone(
      retried.state,
      "keep",
      first.requestId!,
    );
    expect(stale).toBe(retried.state);
    expect(workerPaneActionView(stale, "keep").busy).toBe(true);
  });

  it("shows a failure beside the failed action only and keeps its payload", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    const second = beginWorkerPaneAction(first.state, send());
    const failed = workerPaneActionFailed(
      second.state,
      "keep",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    expect(workerPaneActionView(failed, "keep")).toMatchObject({
      busy: false,
      error: "Baton Helper is not responding.",
    });
    expect(workerPaneActionView(failed, "keep").retryPayload).toEqual(keep());
    expect(workerPaneActionView(failed, "send")).toEqual({
      busy: true,
      error: null,
      retryPayload: null,
    });
    expect(workerPaneActionView(failed, "stop")).toEqual(IDLE);
  });

  it("keeps another action's replayed payload and failure while one starts", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    const failed = workerPaneActionFailed(
      first.state,
      "keep",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const other = beginWorkerPaneAction(failed, send());
    expect(other.started).toBe(true);
    expect(workerPaneActionView(other.state, "keep")).toMatchObject({
      busy: false,
      error: "Baton Helper is not responding.",
    });
    expect(workerPaneActionView(other.state, "send").error).toBeNull();
  });

  it("clears a failed action's own error when it starts again", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, send());
    const failed = workerPaneActionFailed(
      first.state,
      "send",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const again = beginWorkerPaneAction(
      failed,
      send("second try", "second-key"),
    );
    expect(again.started).toBe(true);
    expect(workerPaneActionView(again.state, "send").error).toBeNull();
    expect(again.state.failures).toEqual({});
  });

  it("ignores a stale failure after Try again has a retry in flight", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, send());
    const failed = workerPaneActionFailed(
      first.state,
      "send",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const retried = retryWorkerPaneAction(failed, "send")!;
    const stale = workerPaneActionFailed(
      retried.state,
      "send",
      first.requestId!,
      "late timeout",
    );
    expect(stale).toBe(retried.state);
    expect(workerPaneActionView(stale, "send")).toEqual({
      busy: true,
      error: null,
      retryPayload: null,
    });
  });

  it("records the failed request payload, not a later draft", () => {
    const first = beginWorkerPaneAction(
      INITIAL_WORKER_PANE_ACTION,
      send("first text", "first-key", "thread-1", true),
    );
    const failed = workerPaneActionFailed(
      first.state,
      "send",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    expect(workerPaneActionView(failed, "send").retryPayload).toEqual(
      send("first text", "first-key", "thread-1", true),
    );
  });

  it("replays the exact failed payload on Try again with a new request id", () => {
    const payload = stop("interrupt-key", "thread-1");
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, payload);
    const failed = workerPaneActionFailed(
      first.state,
      "stop",
      first.requestId!,
      "Baton Helper is not responding.",
    );
    const retried = retryWorkerPaneAction(failed, "stop")!;
    expect(retried.requestId).toBe(2);
    expect(retried.payload).toBe(payload);
    expect(workerPaneActionView(retried.state, "stop")).toEqual({
      busy: true,
      error: null,
      retryPayload: null,
    });
    expect(isWorkerPaneActionCurrent(retried.state, "stop", retried.requestId)).toBe(
      true,
    );
    expect(
      isWorkerPaneActionCurrent(retried.state, "stop", first.requestId!),
    ).toBe(false);
    expect(retryWorkerPaneAction(retried.state, "stop")).toBeNull();
  });

  it("replays a queued follow-up with the same text, command, and key", () => {
    const payload = send("first text", "queue-key", "thread-1", true);
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, payload);
    const failed = workerPaneActionFailed(
      first.state,
      "send",
      first.requestId!,
      "timeout",
    );
    expect(retryWorkerPaneAction(failed, "send")!.payload).toEqual(payload);
  });

  it("returns null when Try again has nothing failed to replay", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    expect(retryWorkerPaneAction(first.state, "keep")).toBeNull();
    expect(retryWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, "stop")).toBeNull();
    expect(retryWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, "send")).toBeNull();
  });

  it("clears only the chosen action's failure", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    const failedKeep = workerPaneActionFailed(
      first.state,
      "keep",
      first.requestId!,
      "keep failed",
    );
    const second = beginWorkerPaneAction(failedKeep, send());
    const failedSend = workerPaneActionFailed(
      second.state,
      "send",
      second.requestId!,
      "send failed",
    );
    const cleared = clearWorkerPaneActionFailure(failedSend, "send");
    expect(workerPaneActionView(cleared, "send").error).toBeNull();
    expect(workerPaneActionView(cleared, "keep").error).toBe("keep failed");
    expect(clearWorkerPaneActionFailure(cleared, "stop")).toBe(cleared);
  });

  it("matches a keep payload to its task and stop or send payloads to their thread", () => {
    expect(
      workerPanePayloadInScope(keep("task-1"), {
        taskId: "task-1",
        threadId: "thread-2",
      }),
    ).toBe(true);
    expect(
      workerPanePayloadInScope(keep("task-1"), {
        taskId: "task-2",
        threadId: "thread-1",
      }),
    ).toBe(false);
    expect(
      workerPanePayloadInScope(stop("key", "thread-1"), {
        taskId: "task-9",
        threadId: "thread-1",
      }),
    ).toBe(true);
    expect(
      workerPanePayloadInScope(stop("key", "thread-1"), {
        taskId: "task-1",
        threadId: "thread-2",
      }),
    ).toBe(false);
    expect(
      workerPanePayloadInScope(send("queued text", "key", "thread-1", true), {
        taskId: "task-9",
        threadId: "thread-1",
      }),
    ).toBe(true);
    expect(
      workerPanePayloadInScope(send("queued text", "key", "thread-1", true), {
        taskId: "task-1",
        threadId: "thread-2",
      }),
    ).toBe(false);
  });

  it("clears pending and failures on a scope switch but keeps seq monotonic", () => {
    const first = beginWorkerPaneAction(INITIAL_WORKER_PANE_ACTION, keep());
    const second = beginWorkerPaneAction(first.state, send());
    const failed = workerPaneActionFailed(
      second.state,
      "keep",
      first.requestId!,
      "keep failed",
    );
    const reset = resetWorkerPaneActions(failed);
    expect(reset.seq).toBe(2);
    expect(reset.pending).toEqual({});
    expect(reset.failures).toEqual({});
    expect(workerPaneActionView(reset, "send")).toEqual(IDLE);
    expect(workerPaneActionView(reset, "keep")).toEqual(IDLE);
    expect(workerPaneActionDone(reset, "send", second.requestId!)).toBe(reset);
    expect(workerPaneActionFailed(reset, "keep", first.requestId!, "late")).toBe(
      reset,
    );
    const next = beginWorkerPaneAction(reset, stop());
    expect(next.requestId).toBe(3);
    expect(resetWorkerPaneActions(INITIAL_WORKER_PANE_ACTION)).toBe(
      INITIAL_WORKER_PANE_ACTION,
    );
  });
});
