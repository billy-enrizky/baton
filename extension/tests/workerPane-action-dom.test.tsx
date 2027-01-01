import { afterAll, beforeEach, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import type { OrchestrationTask } from "../src/workspace/catalog";
import { WorkerPane } from "../src/workspace/WorkerPane";

const dom = new JSDOM("<!doctype html><html><body><div id=\"root\"></div></body></html>", {
  url: "https://example.test",
});
const previous = {
  window: globalThis.window,
  document: globalThis.document,
  chrome: (globalThis as unknown as { chrome?: unknown }).chrome,
};
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterAll(() => {
  Object.assign(globalThis, previous);
});

type Sent = { command: string; args: Record<string, unknown> };
type Handler = (args: Record<string, unknown>) => Promise<unknown>;

let sent: Sent[] = [];
let handlers: Record<string, Handler> = {};

function reply(result: unknown) {
  return Promise.resolve({
    ok: true,
    response: { ok: true, result },
  });
}

function task(overrides: Partial<OrchestrationTask> = {}): OrchestrationTask {
  return {
    id: "task-tax-rules",
    title: "tax-rules",
    provider: "codex",
    model: "gpt-6.2-sol",
    status: "completed",
    thread_id: "thread-tax",
    worktree_path: "/tmp/eu-promo-checkout",
    branch: "fix/eu-promo-checkout",
    prompt: "Make EU promo codes apply after regional VAT",
    text: "Done. Sent the result.",
    error: null,
    reasoning_effort: "high",
    created_at: "2026-12-25T12:00:00.000Z",
    finished_at: "2026-12-25T12:00:38.000Z",
    keep_open: false,
    auto_close: null,
    ...overrides,
  };
}

beforeEach(() => {
  sent = [];
  handlers = {
    messages: () =>
      reply({ messages: [], cursor: 0, running_turns: 0, live: null }),
    queue: () => reply({ queue: [] }),
  };
  (globalThis as unknown as { chrome: unknown }).chrome = {
    runtime: {
      sendMessage: (message: {
        request?: { command?: string; args?: Record<string, unknown> };
      }) => {
        const command = message.request?.command ?? "";
        const args = message.request?.args ?? {};
        sent.push({ command, args });
        const handler = handlers[command];
        if (!handler) throw new Error(`unexpected command ${command}`);
        return handler(args);
      },
    },
  };
});

function calls(command: string) {
  return sent.filter((entry) => entry.command === command);
}

function click(element: Element) {
  element.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
}

function typeInto(textarea: HTMLTextAreaElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(
    dom.window.HTMLTextAreaElement.prototype,
    "value",
  )?.set;
  setter?.call(textarea, value);
  textarea.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

type Mounted = { root: Root; container: HTMLElement };

async function mount(element: ReactNode): Promise<Mounted> {
  const container = document.createElement("div");
  container.setAttribute("data-test-container", "");
  document.body.append(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(element);
  });
  await flush();
  return { root, container };
}

async function unmount({ root, container }: Mounted) {
  await act(async () => {
    root.unmount();
  });
  container.remove();
}

function submitForm() {
  const form = document.querySelector<HTMLFormElement>("form.worker-pane__composer");
  form?.dispatchEvent(
    new dom.window.Event("submit", { bubbles: true, cancelable: true }),
  );
}

describe("worker pane action DOM", () => {
  test("a failed Keep open shows Try again inline and replays the exact task", async () => {
    let attempts = 0;
    handlers["worker-keep-open"] = () => {
      attempts += 1;
      if (attempts === 1) {
        return Promise.reject(new Error("native host timed out (worker-keep-open)"));
      }
      return reply({ task_id: "task-tax-rules", keep_open: true, changed: true });
    };
    const kept: string[] = [];
    const mounted = await mount(
      <WorkerPane
        task={task()}
        onKeptOpen={(taskId) => kept.push(taskId)}
      />,
    );
    const keepButton = document.querySelector<HTMLButtonElement>(
      '[data-action="worker-keep-open"]',
    )!;
    await act(async () => {
      click(keepButton);
    });
    await flush();
    const block = document.querySelector('[data-worker-action-error="keep"]');
    expect(block?.getAttribute("role")).toBe("alert");
    expect(block?.textContent).toContain("Baton Helper is not responding.");
    expect(block?.textContent).toContain("Try again");
    expect(document.querySelector("[data-worker-error-line]")).toBeNull();
    expect(keepButton.getAttribute("aria-busy")).toBeNull();
    expect(keepButton.disabled).toBe(false);
    expect(calls("worker-keep-open")).toHaveLength(1);

    await act(async () => {
      click(
        document.querySelector(
          '[data-worker-action-error="keep"] [data-action="retry-worker-action"]',
        )!,
      );
    });
    await flush();
    expect(calls("worker-keep-open")).toHaveLength(2);
    expect(calls("worker-keep-open")[1]?.args).toEqual(
      calls("worker-keep-open")[0]?.args,
    );
    expect(calls("worker-keep-open")[0]?.args).toEqual({ task: "task-tax-rules" });
    expect(kept).toEqual(["task-tax-rules"]);
    expect(document.querySelector('[data-worker-action-error="keep"]')).toBeNull();
    expect(document.querySelector('[data-action="worker-keep-open"]')).toBeNull();
    await unmount(mounted);
  });

  test("a failed follow-up keeps the prompt, shows Try again, and replays the same idempotency key", async () => {
    let attempts = 0;
    handlers.submit = () => {
      attempts += 1;
      if (attempts === 1) {
        return Promise.reject(new Error("native host timed out (submit)"));
      }
      return reply({ thread_id: "thread-tax", queued: false });
    };
    const mounted = await mount(<WorkerPane task={task()} />);
    const textarea = document.querySelector<HTMLTextAreaElement>(
      "[data-worker-prompt]",
    )!;
    await act(async () => {
      typeInto(textarea, "Also cover the UK VAT rate");
    });
    await act(async () => {
      submitForm();
    });
    await flush();
    const block = document.querySelector('[data-worker-action-error="send"]');
    expect(block?.getAttribute("role")).toBe("alert");
    expect(block?.textContent).toContain("Baton Helper is not responding.");
    expect(block?.textContent).toContain("Try again");
    expect(textarea.value).toBe("Also cover the UK VAT rate");
    expect(
      document.querySelector<HTMLButtonElement>("[data-worker-send]")?.getAttribute(
        "aria-busy",
      ),
    ).toBeNull();
    const first = calls("submit")[0]?.args;
    expect(first).toMatchObject({
      thread: "thread-tax",
      text: "Also cover the UK VAT rate",
      skip_handoff: true,
    });
    expect(typeof first?.idempotency_key).toBe("string");

    await act(async () => {
      click(
        document.querySelector(
          '[data-worker-action-error="send"] [data-action="retry-worker-action"]',
        )!,
      );
    });
    await flush();
    const submitCalls = calls("submit");
    expect(submitCalls).toHaveLength(2);
    expect(submitCalls[1]?.args).toEqual(first);
    expect(textarea.value).toBe("");
    expect(document.querySelector('[data-worker-action-error="send"]')).toBeNull();
    await unmount(mounted);
  });

  test("a reply that lands after a task switch never paints the next worker", async () => {
    const deferred = () => {
      let resolve!: (value: unknown) => void;
      const promise = new Promise<unknown>((done) => {
        resolve = done;
      });
      return { promise, resolve };
    };
    const keepReply = deferred();
    const sendReply = deferred();
    handlers["worker-keep-open"] = () => keepReply.promise;
    handlers.submit = () => sendReply.promise;
    const kept: string[] = [];
    const mounted = await mount(
      <WorkerPane
        task={task({ status: "completed" })}
        onKeptOpen={(taskId) => kept.push(taskId)}
      />,
    );
    await act(async () => {
      click(
        document.querySelector<HTMLButtonElement>(
          '[data-action="worker-keep-open"]',
        )!,
      );
    });
    await act(async () => {
      typeInto(
        document.querySelector<HTMLTextAreaElement>("[data-worker-prompt]")!,
        "stale worker prompt",
      );
    });
    await act(async () => {
      submitForm();
    });
    await act(async () => {
      mounted.root.render(
        <WorkerPane
          task={task({
            id: "task-other",
            thread_id: "thread-other",
            title: "other",
            status: "completed",
          })}
          onKeptOpen={(taskId) => kept.push(taskId)}
        />,
      );
    });
    await flush();
    expect(calls("worker-keep-open")).toHaveLength(1);
    expect(calls("submit")).toHaveLength(1);
    const nextTextarea = document.querySelector<HTMLTextAreaElement>(
      "[data-worker-prompt]",
    )!;
    await act(async () => {
      typeInto(nextTextarea, "next worker draft");
    });
    await act(async () => {
      keepReply.resolve({
        ok: true,
        response: { ok: true, result: { task_id: "task-tax-rules", kept: true } },
      });
      sendReply.resolve({
        ok: true,
        response: { ok: true, result: { thread_id: "thread-tax", queued: false } },
      });
      await Promise.resolve();
    });
    await flush();
    expect(kept).toEqual([]);
    expect(
      document.querySelector('[data-action="worker-keep-open"]'),
    ).not.toBeNull();
    expect(document.querySelector("[data-worker-stop]")).toBeNull();
    expect(document.querySelector('[data-worker-action-error="send"]')).toBeNull();
    expect(nextTextarea.value).toBe("next worker draft");
    await unmount(mounted);
  });

  test("editing the worker draft clears only the Send prompt failure", async () => {
    handlers.submit = () =>
      Promise.reject(new Error("native host timed out (submit)"));
    const mounted = await mount(<WorkerPane task={task()} />);
    const textarea = document.querySelector<HTMLTextAreaElement>(
      "[data-worker-prompt]",
    )!;
    await act(async () => {
      typeInto(textarea, "first draft");
    });
    await act(async () => {
      submitForm();
    });
    await flush();
    expect(document.querySelector('[data-worker-action-error="send"]')).not.toBeNull();
    await act(async () => {
      typeInto(textarea, "second draft");
    });
    expect(document.querySelector('[data-worker-action-error="send"]')).toBeNull();
    expect(textarea.value).toBe("second draft");
    expect(calls("submit")).toHaveLength(1);
    await unmount(mounted);
  });

  test("a failed Stop shows Try again inline and replays the same interrupt key", async () => {
    let attempts = 0;
    handlers.interrupt = () => {
      attempts += 1;
      if (attempts === 1) {
        return Promise.reject(new Error("native host timed out (interrupt)"));
      }
      return reply({ thread_id: "thread-tax", accepted: false, replayed: false });
    };
    const mounted = await mount(<WorkerPane task={task({ status: "running" })} />);
    const stop = document.querySelector<HTMLButtonElement>("[data-worker-stop]")!;
    await act(async () => {
      click(stop);
    });
    await flush();
    const block = document.querySelector('[data-worker-action-error="stop"]');
    expect(block?.getAttribute("role")).toBe("alert");
    expect(block?.textContent).toContain("Baton Helper is not responding.");
    expect(block?.textContent).toContain("Try again");
    expect(stop.getAttribute("aria-busy")).toBeNull();
    expect(stop.disabled).toBe(false);
    const first = calls("interrupt")[0]?.args;
    expect(first).toMatchObject({ thread: "thread-tax" });
    expect(typeof first?.idempotency_key).toBe("string");

    await act(async () => {
      click(
        document.querySelector(
          '[data-worker-action-error="stop"] [data-action="retry-worker-action"]',
        )!,
      );
    });
    await flush();
    const interrupts = calls("interrupt");
    expect(interrupts).toHaveLength(2);
    expect(interrupts[1]?.args).toEqual(first);
    expect(document.querySelector('[data-worker-action-error="stop"]')).toBeNull();
    await unmount(mounted);
  });
});
