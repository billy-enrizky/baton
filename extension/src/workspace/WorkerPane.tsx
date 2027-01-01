import { useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  ArrowUpIcon,
  CommitIcon,
  Cross2Icon,
  DesktopIcon,
  FileIcon,
} from "@radix-ui/react-icons";
import { MessageBody } from "./MessageBody";
import { transportDetailMessage } from "./hostHealth";
import { BusyLabel, Spinner } from "./Spinner";
import { WorkerGlyph } from "./WorkerGlyph";
import {
  request,
  type InterruptResult,
  type Message,
  type MessagesPage,
  type OrchestrationTask,
  type QueueDrainResult,
  type QueuePage,
  type WorkerKeepOpenResult,
} from "./catalog";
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
  type WorkerPaneAction,
  type WorkerPaneActionState,
  type WorkerPanePayload,
  type WorkerPaneScope,
} from "./workerPaneAction";
import {
  workerActivityIsDuplicate,
  workerActivityLine,
  workerElapsed,
  workerFollowUpControl,
  workerLifetimeState,
  workerPaneGlyph,
  workerPaneState,
  workerPaneStateWord,
  workerPromptText,
  workerResult,
  workerResultIsDuplicate,
  workerStatusLine,
  workerTaskTitle,
} from "./workerPaneModel";

const WORKER_POLL_MS = 900;
const FOLLOW_UP_WAIT_MS = 15_000;

const WORKER_ROLE_WORDS: Record<string, string> = {
  user: "Coordinator",
  assistant: "Worker",
  reasoning: "Thought",
  shell: "Terminal",
  "shell-output": "Output",
  diff: "Changes",
  tool: "Tool",
};

function workerRoleWord(role: string) {
  return WORKER_ROLE_WORDS[role] ?? "Message";
}

function useWorkerClock(active: boolean) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [active]);
  return nowMs;
}

/// Owns the worker pane's actions (Keep open, Stop, Send or Queue prompt) in a
/// ref so each action keeps its own spinner and replayable failure, only the
/// newest request id settles, and a task or thread switch drops every pending
/// request and failure while keeping the request id counter monotonic.
function useWorkerPaneActionController() {
  const stateRef = useRef<WorkerPaneActionState>(INITIAL_WORKER_PANE_ACTION);
  const [state, setState] = useState<WorkerPaneActionState>(
    INITIAL_WORKER_PANE_ACTION,
  );
  function commit(next: WorkerPaneActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(payload: WorkerPanePayload) {
      const next = beginWorkerPaneAction(stateRef.current, payload);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    isCurrent(action: WorkerPaneAction, requestId: number) {
      return isWorkerPaneActionCurrent(stateRef.current, action, requestId);
    },
    done(action: WorkerPaneAction, requestId: number) {
      commit(workerPaneActionDone(stateRef.current, action, requestId));
    },
    fail(action: WorkerPaneAction, requestId: number, message: string) {
      commit(
        workerPaneActionFailed(stateRef.current, action, requestId, message),
      );
    },
    retry(action: WorkerPaneAction) {
      const next = retryWorkerPaneAction(stateRef.current, action);
      if (!next) return null;
      commit(next.state);
      return { requestId: next.requestId, payload: next.payload };
    },
    clear(action: WorkerPaneAction) {
      commit(clearWorkerPaneActionFailure(stateRef.current, action));
    },
    reset() {
      commit(resetWorkerPaneActions(stateRef.current));
    },
  };
}

type WorkerPaneActionErrorProps = {
  action: WorkerPaneAction;
  message: string;
  placement: "banner" | "composer";
  onRetry: () => void;
};

/// Plain inline failure beside the action that failed, so Try again replays
/// the exact request without reaching the workspace banner.
function WorkerPaneActionError({
  action,
  message,
  placement,
  onRetry,
}: WorkerPaneActionErrorProps) {
  return (
    <div
      className={`session-error worker-pane__action-error worker-pane__action-error--${placement}`}
      role="alert"
      data-worker-action-error={action}
    >
      <span>{transportDetailMessage(message)}</span>
      <button
        type="button"
        className="session-error__retry"
        data-action="retry-worker-action"
        data-worker-action={action}
        onClick={onRetry}
      >
        Try again
      </button>
    </div>
  );
}

/// One orchestration worker pane: the task row, the worker thread's real
/// transcript, and a composer that submits, queues, and stops through the same
/// host commands as the main thread. State is read from the host on open and
/// polled only while the task or its thread is live.
export function WorkerPane({
  task,
  onDismiss,
  onKeptOpen,
}: {
  task: OrchestrationTask;
  onDismiss?: (taskId: string) => void;
  onKeptOpen?: (taskId: string) => void;
}) {
  const threadId = task.thread_id;
  const state = workerPaneState(task.status);
  const [messages, setMessages] = useState<Message[]>([]);
  const [live, setLive] = useState("");
  const [threadRunning, setThreadRunning] = useState(false);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [prompt, setPrompt] = useState("");
  const [keptLocally, setKeptLocally] = useState(false);
  const actions = useWorkerPaneActionController();
  const sendView = workerPaneActionView(actions.state, "send");
  const stopView = workerPaneActionView(actions.state, "stop");
  const keepView = workerPaneActionView(actions.state, "keep");
  const [epoch, setEpoch] = useState(0);
  const cursor = useRef(0);
  const loadedThread = useRef<string | null>(null);
  const draining = useRef(false);
  const pendingUntil = useRef(0);
  const autoClosed = useRef(false);
  const sendRef = useRef<HTMLButtonElement | null>(null);
  const transcriptRef = useRef<HTMLDivElement | null>(null);
  /// The pane's committed task and thread. Updated in a layout effect at
  /// commit so a reply that resolves between a thread switch and the reset
  /// effect never settles or paints the next worker, while an abandoned
  /// render cannot overwrite the committed scope.
  const scopeRef = useRef<WorkerPaneScope>({
    taskId: task.id,
    threadId: threadId ?? "",
  });
  useLayoutEffect(() => {
    scopeRef.current = { taskId: task.id, threadId: threadId ?? "" };
  }, [task.id, threadId]);

  const running = state === "running" || threadRunning;
  const effectiveTask = keptLocally
    ? { ...task, keep_open: true, auto_close: { kept: true, closes_at: null } }
    : task;
  const provisionalLifetime = workerLifetimeState(effectiveTask, Date.now(), running);
  const nowMs = useWorkerClock(running || provisionalLifetime.kind === "countdown");
  const elapsed = workerElapsed(task, nowMs);
  const lifetime = workerLifetimeState(effectiveTask, nowMs, running);
  const result = workerResult(task);
  const showResult =
    result?.kind === "text" && !workerResultIsDuplicate(result.text, messages);
  const activity = workerActivityLine(messages);
  const showActivity =
    Boolean(activity) &&
    !workerActivityIsDuplicate(activity as string, messages);
  const statusLine = workerStatusLine(task);
  const control = workerFollowUpControl({
    prompt,
    sending: sendView.busy,
    running,
  });
  const title = workerTaskTitle(task);
  const promptText = workerPromptText(task);
  const stateWord = workerPaneStateWord(state);

  useEffect(() => {
    if (!threadId) {
      setLoading(false);
      return;
    }
    if (loadedThread.current !== threadId) {
      loadedThread.current = threadId;
      cursor.current = 0;
      pendingUntil.current = 0;
      setMessages([]);
      setLive("");
      setThreadRunning(false);
      setLoading(true);
      setLoadError(null);
      setNotice(null);
      setPrompt("");
      setKeptLocally(false);
      autoClosed.current = false;
      actions.reset();
    }
    let active = true;
    let timer = 0;
    const tick = async () => {
      try {
        const page = await request<MessagesPage>("messages", {
          thread: threadId,
          after: cursor.current,
          limit: 200,
        });
        if (!active) return;
        if (page.messages.length > 0) {
          setMessages((current) => [...current, ...page.messages]);
          cursor.current = page.cursor;
          if (page.messages.some((message) => message.role === "assistant")) {
            pendingUntil.current = 0;
          }
        }
        const threadWorking = page.running_turns > 0 || Boolean(page.live);
        if (threadWorking) pendingUntil.current = 0;
        setThreadRunning(threadWorking);
        setLive(page.live?.text ?? "");
        setLoading(false);
        setLoadError(null);
        let keepPolling =
          threadWorking ||
          state === "running" ||
          Date.now() < pendingUntil.current;
        if (!threadWorking) {
          const queued = await request<QueuePage>("queue", { thread: threadId });
          if (!active) return;
          if (queued.queue.length > 0 && !draining.current) {
            draining.current = true;
            try {
              const outcome = await request<QueueDrainResult>("queue-drain", {
                thread: threadId,
                idempotency_key: crypto.randomUUID(),
              });
              if (!active) return;
              if (outcome.drained) {
                pendingUntil.current = Date.now() + FOLLOW_UP_WAIT_MS;
                setThreadRunning(true);
                keepPolling = true;
              } else if (outcome.busy) {
                keepPolling = true;
              }
            } finally {
              draining.current = false;
            }
          }
        }
        if (keepPolling) {
          timer = window.setTimeout(() => void tick(), WORKER_POLL_MS);
        }
      } catch (caught) {
        if (!active) return;
        setLoadError(String(caught));
        setLoading(false);
      }
    };
    void tick();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [threadId, state, epoch]);

  useEffect(() => {
    if (!running) return;
    const element = transcriptRef.current;
    if (element) element.scrollTop = element.scrollHeight;
  }, [running, messages.length, live]);

  /// True only while the reply's request id is still the newest for its
  /// action and its task or thread is still the one on screen.
  function actionIsCurrent(payload: WorkerPanePayload, requestId: number): boolean {
    return (
      workerPanePayloadInScope(payload, scopeRef.current) &&
      actions.isCurrent(payload.kind, requestId)
    );
  }

  function dispatchWorkerAction(payload: WorkerPanePayload, requestId: number) {
    switch (payload.kind) {
      case "keep":
        void runKeepOpen(payload, requestId);
        return;
      case "stop":
        void runStopWorker(payload, requestId);
        return;
      case "send":
        void runSendFollowUp(payload, requestId);
        return;
    }
  }

  /// Replays the exact payload that failed: the same task, prompt text,
  /// command, and idempotency key, so a request that already landed is not
  /// sent twice.
  function retryWorkerAction(action: WorkerPaneAction) {
    const retried = actions.retry(action);
    if (!retried) return;
    setNotice(null);
    dispatchWorkerAction(retried.payload, retried.requestId);
  }

  async function runKeepOpen(
    payload: Extract<WorkerPanePayload, { kind: "keep" }>,
    requestId: number,
  ) {
    try {
      await request<WorkerKeepOpenResult>("worker-keep-open", {
        task: payload.taskId,
      });
      if (!actionIsCurrent(payload, requestId)) return;
      actions.done("keep", requestId);
      setKeptLocally(true);
      onKeptOpen?.(payload.taskId);
    } catch (caught) {
      if (!actionIsCurrent(payload, requestId)) return;
      actions.fail("keep", requestId, String(caught));
    }
  }

  async function runStopWorker(
    payload: Extract<WorkerPanePayload, { kind: "stop" }>,
    requestId: number,
  ) {
    try {
      await request<InterruptResult>("interrupt", {
        thread: payload.threadId,
        idempotency_key: payload.idempotencyKey,
      });
      if (!actionIsCurrent(payload, requestId)) return;
      actions.done("stop", requestId);
      setEpoch((value) => value + 1);
    } catch (caught) {
      if (!actionIsCurrent(payload, requestId)) return;
      actions.fail("stop", requestId, String(caught));
    }
  }

  async function runSendFollowUp(
    payload: Extract<WorkerPanePayload, { kind: "send" }>,
    requestId: number,
  ) {
    try {
      if (payload.running) {
        await request("queue-add", {
          thread: payload.threadId,
          text: payload.text,
          idempotency_key: payload.idempotencyKey,
        });
        if (!actionIsCurrent(payload, requestId)) return;
        actions.done("send", requestId);
        setPrompt((current) => (current === payload.text ? "" : current));
        setNotice("Queued for after the current turn.");
      } else {
        await request("submit", {
          thread: payload.threadId,
          text: payload.text,
          skip_handoff: true,
          idempotency_key: payload.idempotencyKey,
        });
        if (!actionIsCurrent(payload, requestId)) return;
        actions.done("send", requestId);
        pendingUntil.current = Date.now() + FOLLOW_UP_WAIT_MS;
        setPrompt((current) => (current === payload.text ? "" : current));
        setThreadRunning(true);
      }
      setEpoch((value) => value + 1);
    } catch (caught) {
      if (!actionIsCurrent(payload, requestId)) return;
      actions.fail("send", requestId, String(caught));
    }
  }

  function updatePrompt(value: string) {
    setPrompt(value);
    if (sendView.error) actions.clear("send");
  }

  function sendFollowUp() {
    if (!threadId || !prompt.trim() || control.disabled) return;
    const payload: WorkerPanePayload = {
      kind: "send",
      threadId,
      text: prompt,
      running,
      idempotencyKey: crypto.randomUUID(),
    };
    const requestId = actions.begin(payload);
    if (requestId === null) return;
    setNotice(null);
    void runSendFollowUp(payload, requestId);
  }

  useEffect(() => {
    if (
      !onDismiss ||
      autoClosed.current ||
      !lifetime.shouldAutoClose ||
      running ||
      sendView.busy ||
      prompt.trim().length > 0
    ) {
      return;
    }
    autoClosed.current = true;
    onDismiss(task.id);
  }, [
    lifetime.shouldAutoClose,
    running,
    sendView.busy,
    prompt,
    onDismiss,
    task.id,
  ]);

  function keepWorkerOpen() {
    if (!task.id || keepView.busy) return;
    const payload: WorkerPanePayload = { kind: "keep", taskId: task.id };
    const requestId = actions.begin(payload);
    if (requestId === null) return;
    void runKeepOpen(payload, requestId);
  }

  function stopWorker() {
    if (!threadId || stopView.busy) return;
    const payload: WorkerPanePayload = {
      kind: "stop",
      threadId,
      idempotencyKey: crypto.randomUUID(),
    };
    const requestId = actions.begin(payload);
    if (requestId === null) return;
    void runStopWorker(payload, requestId);
  }

  if (!threadId) return null;

  return (
    <article
      className="worker-pane"
      data-worker-pane={task.id}
      data-worker-state={state}
      aria-label={`Worker ${title}`}
    >
      <header className="worker-pane__head">
        <span className="worker-pane__tab">
          <WorkerGlyph glyph={workerPaneGlyph(state)} />
          <h3 className="worker-pane__title" title={title}>
            {title}
          </h3>
        </span>
        <span className="worker-pane__state" data-worker-state-word>
          {stateWord}
        </span>
        {onDismiss ? (
          <button
            type="button"
            className="worker-pane__dismiss"
            data-action="dismiss-worker-pane"
            data-worker-dismiss={task.id}
            aria-label={`Close ${title} pane`}
            title={`Close ${title} pane`}
            onClick={() => onDismiss(task.id)}
          >
            <Cross2Icon aria-hidden width={12} height={12} />
          </button>
        ) : null}
      </header>
      <div className="worker-pane__banner">
        <span className="worker-pane__badge">Worker</span>
        {lifetime.label ? (
          <span
            className="worker-pane__lifetime"
            data-worker-lifetime={lifetime.kind}
            aria-hidden={lifetime.kind === "countdown" || undefined}
          >
            {lifetime.label}
          </span>
        ) : null}
        {elapsed.label ? (
          <span
            className="worker-pane__elapsed"
            aria-hidden={elapsed.counting || undefined}
            data-worker-elapsed
          >
            {elapsed.label}
          </span>
        ) : null}
        {lifetime.kind !== "kept" ? (
          <button
            type="button"
            className="worker-pane__keep-open"
            data-action="worker-keep-open"
            data-worker-keep-open={task.id}
            disabled={keepView.busy}
            aria-busy={keepView.busy || undefined}
            onClick={() => void keepWorkerOpen()}
          >
            {keepView.busy ? <BusyLabel>Keeping...</BusyLabel> : "Keep open"}
          </button>
        ) : null}
        <span className="sr-only" role="status" data-worker-lifetime-status>
          {lifetime.kind === "countdown" ? "Worker finished, closing soon" : ""}
        </span>
      </div>
      {keepView.error ? (
        <WorkerPaneActionError
          action="keep"
          placement="banner"
          message={keepView.error}
          onRetry={() => retryWorkerAction("keep")}
        />
      ) : null}
      <div className="worker-pane__task" data-worker-task>
        <span className="worker-pane__task-kind">Task</span>
        <span className="worker-pane__task-title">{title}</span>
        {promptText ? <p className="worker-pane__prompt">{promptText}</p> : null}
      </div>
      <div
        className="worker-pane__transcript"
        data-worker-transcript
        ref={transcriptRef}
      >
        {loading ? (
          <p className="workspace__detail loading-line" role="status" aria-busy="true">
            <Spinner />
            Loading messages...
          </p>
        ) : messages.length === 0 && !live ? (
          result ? null : (
            <p className="workspace__detail">No messages.</p>
          )
        ) : (
          messages.map((message) => (
            <article
              key={message.id}
              className={`worker-pane__message worker-pane__message--${message.role}`}
              data-role={message.role}
            >
              <h4 className="worker-pane__role">{workerRoleWord(message.role)}</h4>
              <MessageBody text={message.text} role={message.role} />
            </article>
          ))
        )}
        {live ? (
          <article
            className="worker-pane__message worker-pane__message--assistant"
            data-worker-live
          >
            <h4 className="worker-pane__role">Worker</h4>
            <MessageBody text={live} role="assistant" live />
          </article>
        ) : null}
        {showResult && result?.kind === "text" ? (
          <p className="worker-pane__result" data-worker-result>
            {result.text}
          </p>
        ) : null}
        {result?.kind === "working" ? (
          <p className="worker-pane__working" data-worker-working>
            <span className="worker-pane__live-dot" aria-hidden="true" />
            {result.text}
          </p>
        ) : null}
        {result?.kind === "error" ? (
          <p className="worker-pane__error" data-worker-error>
            {result.text}
          </p>
        ) : null}
        {showActivity && activity ? (
          <p className="worker-pane__activity" data-worker-activity>
            {activity}
          </p>
        ) : null}
      </div>
      <form
        className="worker-pane__composer"
        onSubmit={(event) => {
          event.preventDefault();
          void sendFollowUp();
        }}
      >
        <label className="worker-pane__composer-label">
          <span className="sr-only">{`Message ${title}`}</span>
          <textarea
            name={`worker-prompt-${task.id}`}
            data-worker-prompt
            rows={2}
            value={prompt}
            placeholder="Ask anything, @ to mention files, / for commands"
            onChange={(event) => updatePrompt(event.target.value)}
            onInput={(event) => updatePrompt(event.currentTarget.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
                event.preventDefault();
                void sendFollowUp();
              } else if (event.key === "Escape") {
                event.preventDefault();
                sendRef.current?.focus();
              }
            }}
          />
        </label>
        <div className="worker-pane__composer-row">
          <span className="worker-pane__model" title={statusLine.model}>
            {statusLine.model}
          </span>
          {running ? (
            <button
              type="button"
              className="worker-pane__stop"
              data-worker-stop
              aria-label={`Stop ${title}`}
              onClick={() => void stopWorker()}
              disabled={stopView.busy}
              aria-busy={stopView.busy || undefined}
            >
              {stopView.busy ? <BusyLabel>Stopping...</BusyLabel> : "Stop"}
            </button>
          ) : null}
          <button
            ref={sendRef}
            type="submit"
            className="worker-pane__send"
            data-worker-send={task.id}
            data-send-state={control.action}
            disabled={control.disabled}
            aria-busy={control.busy || undefined}
          >
            {control.busy ? (
              <Spinner />
            ) : (
              <ArrowUpIcon aria-hidden width={14} height={14} />
            )}
            <span>{control.label}</span>
          </button>
        </div>
        {stopView.error ? (
          <WorkerPaneActionError
            action="stop"
            placement="composer"
            message={stopView.error}
            onRetry={() => retryWorkerAction("stop")}
          />
        ) : null}
        {sendView.error ? (
          <WorkerPaneActionError
            action="send"
            placement="composer"
            message={sendView.error}
            onRetry={() => retryWorkerAction("send")}
          />
        ) : null}
      </form>
      {notice ? (
        <p className="workspace__detail" role="status" data-worker-notice>
          {notice}
        </p>
      ) : null}
      {loadError ? (
        <p className="worker-pane__error" role="alert" data-worker-error-line>
          {transportDetailMessage(loadError)}
        </p>
      ) : null}
      <footer className="worker-pane__status" data-worker-status>
        <span className="worker-pane__status-item">
          <DesktopIcon aria-hidden width={12} height={12} />
          {statusLine.host}
        </span>
        {statusLine.folder ? (
          <span className="worker-pane__status-item" title={task.worktree_path ?? undefined}>
            <FileIcon aria-hidden width={12} height={12} />
            {statusLine.folder}
          </span>
        ) : null}
        {statusLine.branch ? (
          <span className="worker-pane__status-item" data-worker-branch>
            <CommitIcon aria-hidden width={12} height={12} />
            {statusLine.branch}
          </span>
        ) : null}
      </footer>
    </article>
  );
}
