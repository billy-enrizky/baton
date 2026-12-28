import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ThreadDeleteDialog } from "../src/workspace/ThreadDeleteDialog";
import { ThreadRowMenu } from "../src/workspace/ThreadRowMenu";

const dom = new JSDOM(
  '<!doctype html><html><body><div id="root"></div></body></html>',
  { url: "https://example.test" },
);
Object.assign(dom.window.HTMLElement.prototype, {
  attachEvent() {},
  detachEvent() {},
});
const previous = {
  window: globalThis.window,
  document: globalThis.document,
  navigator: globalThis.navigator,
};
Object.assign(globalThis, {
  window: dom.window,
  document: dom.window.document,
  navigator: dom.window.navigator,
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const dialogProto = dom.window.HTMLDialogElement?.prototype;
let showModalCalls = 0;
beforeAll(() => {
  if (!dialogProto) return;
  dialogProto.showModal = function showModal() {
    showModalCalls += 1;
    this.setAttribute("open", "");
  };
  dialogProto.close = function close() {
    this.removeAttribute("open");
  };
});

afterAll(() => {
  Object.assign(globalThis, previous);
});

function render() {
  const container = document.getElementById("root")!;
  const root = createRoot(container);
  return {
    root,
    async show(node: React.ReactNode) {
      await act(async () => root.render(node));
    },
  };
}

function click(element: Element) {
  element.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
}

describe("thread row menu DOM", () => {
  test("opens a portaled menu, focuses Delete thread, and returns the opener", async () => {
    const openers: HTMLElement[] = [];
    const { root, show } = render();
    await show(
      <ThreadRowMenu title="Fix tab broker" onDelete={(opener) => openers.push(opener)} />,
    );
    const trigger = document.querySelector<HTMLButtonElement>(
      '[data-action="thread-actions"]',
    )!;
    expect(trigger.getAttribute("aria-label")).toBe("Thread actions for Fix tab broker");
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    await act(async () => click(trigger));
    const menu = document.querySelector<HTMLElement>("[data-thread-menu]");
    expect(menu).not.toBeNull();
    expect(menu?.getAttribute("role")).toBe("menu");
    const item = document.querySelector<HTMLButtonElement>(
      '[data-thread-menu] [data-action="delete-thread"]',
    )!;
    expect(item.textContent).toContain("Delete thread");
    expect(document.activeElement).toBe(item);
    await act(async () => click(item));
    expect(openers).toEqual([trigger]);
    expect(document.querySelector("[data-thread-menu]")).toBeNull();
    await act(async () => root.unmount());
  });

  test("closes on Escape, outside pointerdown, and a second trigger click", async () => {
    const { root, show } = render();
    await show(<ThreadRowMenu title="Fix tab broker" onDelete={() => {}} />);
    const trigger = document.querySelector<HTMLButtonElement>(
      '[data-action="thread-actions"]',
    )!;
    await act(async () => click(trigger));
    const item = document.querySelector<HTMLButtonElement>(
      '[data-thread-menu] [data-action="delete-thread"]',
    )!;
    await act(async () => {
      item.dispatchEvent(
        new dom.window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
      );
    });
    expect(document.querySelector("[data-thread-menu]")).toBeNull();
    expect(document.activeElement).toBe(trigger);

    await act(async () => click(trigger));
    await act(async () => {
      document.dispatchEvent(
        new dom.window.MouseEvent("pointerdown", { bubbles: true }),
      );
    });
    expect(document.querySelector("[data-thread-menu]")).toBeNull();

    await act(async () => click(trigger));
    await act(async () => click(trigger));
    expect(document.querySelector("[data-thread-menu]")).toBeNull();
    await act(async () => root.unmount());
  });
});

describe("thread delete dialog DOM", () => {
  const target = {
    id: "abcdef1234567890",
    title: "Fix tab broker",
    project: "baton",
    running: true,
  };

  test("shows the title, identity, copy, running warning, and focuses Cancel", async () => {
    let cancels = 0;
    let confirms = 0;
    showModalCalls = 0;
    const { root, show } = render();
    await show(
      <ThreadDeleteDialog
        target={target}
        busy={null}
        error={null}
        onCancel={() => {
          cancels += 1;
        }}
        onConfirm={() => {
          confirms += 1;
        }}
      />,
    );
    const dialog = document.querySelector<HTMLDialogElement>("[data-thread-delete-dialog]")!;
    expect(showModalCalls).toBe(1);
    expect(dialog.open).toBe(true);
    expect(dialog.getAttribute("role")).toBe("alertdialog");
    expect(dialog.textContent).toContain('Delete thread "Fix tab broker"?');
    expect(dialog.querySelector("code")?.textContent).toBe("abcdef12");
    expect(dialog.textContent).toContain("baton");
    expect(dialog.textContent).toContain(
      "This permanently deletes the thread and its transcript, checkpoints, queue, and saved side chats.",
    );
    expect(dialog.textContent).toContain(
      "A turn is running. Confirming stops it before deleting.",
    );
    const cancel = dialog.querySelector<HTMLButtonElement>(
      '[data-action="cancel-delete-thread"]',
    )!;
    const confirm = dialog.querySelector<HTMLButtonElement>(
      '[data-action="confirm-delete-thread"]',
    )!;
    expect(document.activeElement).toBe(cancel);
    expect(confirm.textContent).toBe("Delete thread");
    await act(async () => click(confirm));
    expect(confirms).toBe(1);
    await act(async () => click(cancel));
    expect(cancels).toBe(1);
    await act(async () => root.unmount());
    expect(dialog.open).toBe(false);
  });

  test("disables both actions while busy and ignores Escape and backdrop", async () => {
    let cancels = 0;
    const { root, show } = render();
    await show(
      <ThreadDeleteDialog
        target={target}
        busy="stopping"
        error={null}
        onCancel={() => {
          cancels += 1;
        }}
        onConfirm={() => {}}
      />,
    );
    const dialog = document.querySelector<HTMLDialogElement>("[data-thread-delete-dialog]")!;
    const cancel = dialog.querySelector<HTMLButtonElement>(
      '[data-action="cancel-delete-thread"]',
    )!;
    const confirm = dialog.querySelector<HTMLButtonElement>(
      '[data-action="confirm-delete-thread"]',
    )!;
    expect(cancel.disabled).toBe(true);
    expect(confirm.disabled).toBe(true);
    expect(confirm.textContent).toBe("Stopping turn...");
    await act(async () => {
      dialog.dispatchEvent(
        new dom.window.Event("cancel", { bubbles: false, cancelable: true }),
      );
    });
    await act(async () => click(dialog));
    expect(cancels).toBe(0);

    await show(
      <ThreadDeleteDialog
        target={target}
        busy="deleting"
        error="cannot delete thread: a turn is running"
        onCancel={() => {
          cancels += 1;
        }}
        onConfirm={() => {}}
      />,
    );
    expect(
      dialog.querySelector<HTMLButtonElement>('[data-action="confirm-delete-thread"]')
        ?.textContent,
    ).toBe("Deleting...");
    expect(dialog.querySelector('[role="alert"]')?.textContent).toBe(
      "cannot delete thread: a turn is running",
    );
    await act(async () => root.unmount());
  });

  test("dismisses on Escape and backdrop only while idle", async () => {
    let cancels = 0;
    const { root, show } = render();
    await show(
      <ThreadDeleteDialog
        target={{ ...target, running: false }}
        busy={null}
        error={null}
        onCancel={() => {
          cancels += 1;
        }}
        onConfirm={() => {}}
      />,
    );
    const dialog = document.querySelector<HTMLDialogElement>("[data-thread-delete-dialog]")!;
    expect(dialog.textContent).not.toContain("A turn is running.");
    await act(async () => click(dialog));
    expect(cancels).toBe(1);
    await act(async () => {
      dialog.dispatchEvent(
        new dom.window.Event("cancel", { bubbles: false, cancelable: true }),
      );
    });
    expect(cancels).toBe(2);
    await act(async () => root.unmount());
  });
});
