import { afterAll, afterEach, beforeEach, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import type { ProjectListRow, Worktree } from "../src/workspace/catalog";
import { NewThreadDialog } from "../src/workspace/NewThreadDialog";

const dom = new JSDOM("<!doctype html><html><body><div id=\"root\"></div></body></html>", {
  url: "https://example.test",
  pretendToBeVisual: true,
});
const previousDescriptors = new Map<string, PropertyDescriptor | undefined>();
function setGlobal(key: string, value: unknown) {
  if (!previousDescriptors.has(key)) {
    previousDescriptors.set(key, Object.getOwnPropertyDescriptor(globalThis, key));
  }
  Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
}
setGlobal("window", dom.window);
setGlobal("document", dom.window.document);
setGlobal("navigator", dom.window.navigator);
Object.assign(dom.window.HTMLElement.prototype, {
  attachEvent() {},
  detachEvent() {},
});
Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", {
  configurable: true,
  writable: true,
  value: true,
});

afterAll(() => {
  for (const [key, descriptor] of previousDescriptors) {
    if (descriptor) Object.defineProperty(globalThis, key, descriptor);
    else delete (globalThis as Record<string, unknown>)[key];
  }
});

type HostReply = { ok: boolean; result?: unknown; error?: string };
type Call = { command: string; args: Record<string, unknown> };
let handler: (command: string, args: Record<string, unknown>) => HostReply | Promise<HostReply>;
let calls: Call[] = [];

function installChrome() {
  setGlobal("chrome", {
    runtime: {
      sendMessage: async (message: {
        request: { command: string; args?: Record<string, unknown> };
      }) => {
        const { command, args = {} } = message.request;
        calls.push({ command, args });
        const reply = await handler(command, args);
        return reply.ok
          ? { ok: true, response: { ok: true, result: reply.result } }
          : {
              ok: true,
              response: { ok: false, error: { message: reply.error ?? "host error" } },
            };
      },
    },
  });
}

function project(root: string, name: string): ProjectListRow {
  return {
    root,
    name,
    threads: 0,
    last_active: "",
    latest_thread: null,
    latest_title: null,
    trusted: true,
  };
}

const worktrees: Worktree[] = [
  { path: "/work/alpha", branch: "main", head: "abc123" },
  {
    path: "/home/.baton/worktrees/1234/feature-x",
    branch: "feature/x",
    head: "def456",
  },
];

let root: Root | null = null;
let container: HTMLDivElement | null = null;

beforeEach(() => {
  calls = [];
  installChrome();
  container = document.createElement("div");
  document.body.appendChild(container);
  handler = (command) => {
    if (command === "project-list") {
      return { ok: true, result: { projects: [project("/work/alpha", "Alpha"), project("/work/beta", "Beta")] } };
    }
    if (command === "worktrees") return { ok: true, result: { worktrees } };
    return { ok: true, result: {} };
  };
});

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount());
    root = null;
  }
  container?.remove();
  container = null;
});

async function renderDialog(props: Partial<React.ComponentProps<typeof NewThreadDialog>> = {}) {
  root = createRoot(container!);
  await act(async () => {
    root!.render(
      <NewThreadDialog
        initialProject={props.initialProject ?? ""}
        recentProjects={props.recentProjects ?? []}
        onClose={props.onClose ?? (() => {})}
        onStart={props.onStart ?? (() => {})}
      />,
    );
  });
  await flush();
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

async function setValue(input: HTMLInputElement | null, value: string) {
  if (!input) throw new Error("missing input");
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(
      dom.window.HTMLInputElement.prototype,
      "value",
    )?.set;
    setter?.call(input, value);
    input.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
    input.dispatchEvent(new dom.window.Event("change", { bubbles: true }));
  });
}

function click(element: Element | null) {
  if (!element) throw new Error("missing element");
  element.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
}

function dialog() {
  return document.querySelector<HTMLDialogElement>("[data-new-thread-dialog]")!;
}

describe("new thread dialog DOM", () => {
  test("shows a spinner while projects load, then selects a project and worktree", async () => {
    let releaseProjects: (() => void) | null = null;
    const projectsGate = new Promise<void>((resolve) => {
      releaseProjects = resolve;
    });
    handler = async (command) => {
      if (command === "project-list") {
        await projectsGate;
        return {
          ok: true,
          result: { projects: [project("/work/alpha", "Alpha"), project("/work/beta", "Beta")] },
        };
      }
      if (command === "worktrees") return { ok: true, result: { worktrees } };
      return { ok: true, result: {} };
    };
    const starts: Array<{ cwd: string; projectRoot?: string }> = [];
    await renderDialog({
      onStart: (cwd, projectRoot) => starts.push({ cwd, projectRoot }),
    });
    expect(dialog().querySelector("[data-spinner]")).not.toBeNull();
    expect(dialog().textContent).toContain("Loading projects...");
    await act(async () => releaseProjects?.());
    await flush();
    expect(dialog().querySelectorAll('[data-action="choose-new-thread-project"]').length).toBe(2);

    await act(async () => click(dialog().querySelector('[data-project-root="/work/beta"]')));
    await flush();
    expect(calls.some((call) => call.command === "worktrees" && call.args.cwd === "/work/beta")).toBe(true);
    const rows = Array.from(
      dialog().querySelectorAll('[data-action="choose-new-thread-worktree"]'),
    );
    expect(rows.length).toBe(3);
    expect(rows[0]!.textContent).toContain("Project folder");
    expect(rows.some((row) => row.textContent?.includes("feature/x"))).toBe(true);

    await act(async () =>
      click(dialog().querySelector('[data-worktree-path="/home/.baton/worktrees/1234/feature-x"]')),
    );
    await act(async () => click(dialog().querySelector('[data-action="start-new-thread"]')));
    expect(starts).toEqual([
      {
        cwd: "/home/.baton/worktrees/1234/feature-x",
        projectRoot: "/work/beta",
      },
    ]);
  });

  test("validates the branch, creates a worktree, and starts the thread there", async () => {
    let releaseCreate: (() => void) | null = null;
    const createGate = new Promise<void>((resolve) => {
      releaseCreate = resolve;
    });
    handler = async (command, args) => {
      if (command === "project-list") return { ok: true, result: { projects: [project("/work/alpha", "Alpha")] } };
      if (command === "worktrees") return { ok: true, result: { worktrees } };
      if (command === "worktree-create") {
        await createGate;
        return {
          ok: true,
          result: { path: `/home/.baton/worktrees/5678/${String(args.branch)}`, branch: args.branch },
        };
      }
      return { ok: true, result: {} };
    };
    const starts: Array<{ cwd: string; projectRoot?: string }> = [];
    await renderDialog({
      initialProject: "/work/alpha",
      onStart: (cwd, projectRoot) => starts.push({ cwd, projectRoot }),
    });
    expect(dialog().textContent).toContain("Project folder");

    await act(async () => click(dialog().querySelector('[data-action="new-thread-new-worktree"]')));
    expect(dialog().querySelector('input[name="newThreadBranch"]')).not.toBeNull();
    await act(async () => click(dialog().querySelector('[data-action="start-new-thread"]')));
    expect(dialog().querySelector('[role="alert"]')?.textContent).toBe("Enter a branch name.");

    const input = dialog().querySelector<HTMLInputElement>('input[name="newThreadBranch"]');
    await setValue(input, "bad branch");
    await act(async () => click(dialog().querySelector('[data-action="start-new-thread"]')));
    expect(dialog().querySelector('[role="alert"]')?.textContent).toBe(
      "Branch names cannot contain spaces.",
    );
    expect(calls.some((call) => call.command === "worktree-create")).toBe(false);

    await setValue(input, "feature/new");
    await act(async () => click(dialog().querySelector('[data-action="start-new-thread"]')));
    const start = dialog().querySelector<HTMLButtonElement>('[data-action="start-new-thread"]')!;
    expect(start.getAttribute("aria-busy")).toBe("true");
    expect(start.querySelector("[data-spinner]")).not.toBeNull();
    expect(start.textContent).toContain("Creating worktree...");
    await act(async () => releaseCreate?.());
    await flush();
    expect(calls.some(
      (call) =>
        call.command === "worktree-create" &&
        call.args.cwd === "/work/alpha" &&
        call.args.branch === "feature/new",
    )).toBe(true);
    expect(starts).toEqual([
      {
        cwd: "/home/.baton/worktrees/5678/feature/new",
        projectRoot: "/work/alpha",
      },
    ]);
  });

  test("creates a project from an unmatched query and selects it", async () => {
    handler = (command, args) => {
      if (command === "project-list") return { ok: true, result: { projects: [project("/work/alpha", "Alpha")] } };
      if (command === "project-create") {
        return {
          ok: true,
          result: { path: `/Users/test/Projects/${String(args.input)}`, name: args.input, created: true, registered: true },
        };
      }
      if (command === "worktrees") return { ok: true, result: { worktrees: [] } };
      return { ok: true, result: {} };
    };
    await renderDialog();
    const search = dialog().querySelector<HTMLInputElement>('input[name="newThreadProjectQuery"]');
    await setValue(search, "fresh-app");
    expect(dialog().querySelector('[data-action="create-new-thread-project"]')?.textContent).toContain(
      "Create project",
    );
    await act(async () =>
      click(dialog().querySelector('[data-action="create-new-thread-project"]')),
    );
    await flush();
    expect(calls.some((call) => call.command === "project-create" && call.args.input === "fresh-app")).toBe(true);
    expect(calls.some((call) => call.command === "worktrees" && call.args.cwd === "/Users/test/Projects/fresh-app")).toBe(true);
    expect(dialog().textContent).toContain(
      "This folder is not a git repository. The thread runs in the folder.",
    );
    expect(dialog().querySelector('[data-action="new-thread-new-worktree"]')).toBeNull();
  });

  test("does not flash New worktree before the worktree check settles", async () => {
    let releaseWorktrees: (() => void) | null = null;
    const worktreesGate = new Promise<void>((resolve) => {
      releaseWorktrees = resolve;
    });
    handler = async (command) => {
      if (command === "project-list") {
        return { ok: true, result: { projects: [project("/work/alpha", "Alpha")] } };
      }
      if (command === "worktrees") {
        await worktreesGate;
        return { ok: true, result: { worktrees: [] } };
      }
      return { ok: true, result: {} };
    };
    await renderDialog({ initialProject: "/work/alpha" });
    expect(dialog().textContent).toContain("Loading worktrees...");
    expect(dialog().querySelector('[data-action="new-thread-new-worktree"]')).toBeNull();
    await act(async () => releaseWorktrees?.());
    await flush();
    expect(dialog().querySelector('[data-action="new-thread-new-worktree"]')).toBeNull();
    expect(dialog().textContent).toContain(
      "This folder is not a git repository. The thread runs in the folder.",
    );
  });

  test("ignores close while busy and drops a late reply after unmount", async () => {
    let releaseCreate: (() => void) | null = null;
    const createGate = new Promise<void>((resolve) => {
      releaseCreate = resolve;
    });
    handler = async (command) => {
      if (command === "project-list") return { ok: true, result: { projects: [project("/work/alpha", "Alpha")] } };
      if (command === "worktrees") return { ok: true, result: { worktrees } };
      if (command === "worktree-create") {
        await createGate;
        return { ok: true, result: { path: "/home/.baton/worktrees/5678/late", branch: "late" } };
      }
      return { ok: true, result: {} };
    };
    const starts: string[] = [];
    let closes = 0;
    await renderDialog({
      initialProject: "/work/alpha",
      onStart: (cwd) => starts.push(cwd),
      onClose: () => {
        closes += 1;
      },
    });
    await act(async () => click(dialog().querySelector('[data-action="new-thread-new-worktree"]')));
    await setValue(
      dialog().querySelector<HTMLInputElement>('input[name="newThreadBranch"]'),
      "late",
    );
    await act(async () => click(dialog().querySelector('[data-action="start-new-thread"]')));
    const cancel = dialog().querySelector<HTMLButtonElement>('[data-action="cancel-new-thread"]')!;
    expect(cancel.disabled).toBe(true);
    await act(async () => click(cancel));
    await act(async () => click(dialog()));
    await act(async () => {
      dialog().dispatchEvent(new dom.window.Event("cancel", { bubbles: false, cancelable: true }));
    });
    expect(closes).toBe(0);

    await act(async () => root?.unmount());
    root = null;
    await act(async () => releaseCreate?.());
    await flush();
    expect(starts).toEqual([]);
  });
});
