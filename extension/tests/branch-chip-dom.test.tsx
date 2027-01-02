import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { BranchChip } from "../src/workspace/BranchChip";
import type { BranchRow } from "../src/workspace/branchModel";
import type { GitBranchList } from "../src/workspace/catalog";

const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', {
  url: "https://example.test",
});
// React's legacy input polyfill calls attachEvent/detachEvent on focus when
// react-dom loaded before jsdom owned globalThis; stub them so focusing the
// search input stays quiet in this jsdom-only test.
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

afterAll(() => {
  Object.assign(globalThis, previous);
});

const list: GitBranchList = {
  cwd: "/repo",
  is_repo: true,
  current: "main",
  detached: false,
  branches: [
    { name: "main", current: true, upstream: "origin/main", committed_at: 30 },
    { name: "release/1.2", current: false, upstream: null, committed_at: 10 },
  ],
  remotes: [],
  changed_files: 0,
  operation: null,
  conflicts: false,
  status_error: null,
  error: null,
};

function render() {
  const container = document.getElementById("root")!;
  const root = createRoot(container);
  return {
    root,
    async show(next: ReactNode) {
      await act(async () => root.render(next));
    },
  };
}

function typeInto(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(
    dom.window.HTMLInputElement.prototype,
    "value",
  )?.set;
  setter?.call(input, value);
  input.dispatchEvent(new dom.window.Event("input", { bubbles: true }));
}

describe("branch chip DOM", () => {
  test("opens, filters, and selects a new branch name", async () => {
    const selected: BranchRow[] = [];
    const searches: string[] = [];
    const { root, show } = render();
    const props = {
      branch: "main",
      open: true,
      list,
      error: null,
      onOpenChange: () => {},
      onSearch: (query: string) => searches.push(query),
      onSelect: (row: BranchRow) => selected.push(row),
    };
    await show(<BranchChip {...props} />);
    const search = document.querySelector<HTMLInputElement>("[data-branch-search]");
    expect(search).not.toBeNull();
    await act(async () => {
      typeInto(search!, "topic");
    });
    const create = document.querySelector<HTMLButtonElement>('[data-action="create-branch"]');
    expect(create?.textContent).toContain("Create branch topic");
    await act(async () => {
      create?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(selected).toEqual([{ kind: "create", name: "topic" }]);
    await act(async () => root.unmount());
  });

  test("selects a local branch from the list and treats the current row as a close", async () => {
    const selected: BranchRow[] = [];
    const changes: boolean[] = [];
    const { root, show } = render();
    const props = {
      branch: "main",
      open: true,
      list,
      error: null,
      onOpenChange: (open: boolean) => changes.push(open),
      onSearch: () => {},
      onSelect: (row: BranchRow) => selected.push(row),
    };
    await show(<BranchChip {...props} />);
    const current = document.querySelector<HTMLButtonElement>(
      '[data-branch-option="main"]',
    );
    expect(current?.dataset.branchCurrent).toBe("true");
    await act(async () => {
      current?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(selected).toEqual([]);
    expect(changes).toContain(false);

    const release = document.querySelector<HTMLButtonElement>(
      '[data-branch-option="release/1.2"]',
    );
    await act(async () => {
      release?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(selected).toEqual([
      {
        kind: "local",
        name: "release/1.2",
        current: false,
        upstream: null,
        committedAt: 10,
      },
    ]);
    await act(async () => root.unmount());
  });

  test("shows the blocked reason and disables branch rows while a turn runs", async () => {
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={list}
        error={null}
        blockedReason="Wait for this chat's turn to finish."
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const hint = document.querySelector("[data-branch-hint]");
    expect(hint?.textContent).toContain("Wait for this chat's turn to finish.");
    expect(
      document
        .querySelector('[data-branch-option="release/1.2"]')
        ?.getAttribute("aria-disabled"),
    ).toBe("true");
    await act(async () => root.unmount());
  });

  test("shows a switch error in the reserved hint and announces it", async () => {
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={list}
        error="Your local changes would be overwritten."
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const hint = document.querySelector("[data-branch-hint]");
    expect(hint?.getAttribute("role")).toBe("alert");
    expect(hint?.getAttribute("data-branch-error")).toBe("true");
    expect(hint?.textContent).toContain("local changes");
    await act(async () => root.unmount());
  });

  test("shows a switch failure with Try again and calls the retry", async () => {
    let retried = 0;
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={list}
        error={null}
        switchError="Baton Helper is not responding."
        onRetry={() => {
          retried += 1;
        }}
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const block = document.querySelector("[data-branch-switch-error]");
    expect(block?.getAttribute("role")).toBe("alert");
    expect(block?.textContent).toContain("Baton Helper is not responding.");
    const retry = block?.querySelector<HTMLButtonElement>(
      '[data-action="retry-branch-switch"]',
    );
    expect(retry?.textContent?.trim()).toBe("Try again");
    await act(async () => retry?.click());
    expect(retried).toBe(1);
    // The retry clears the failure and unmounts its button, so focus returns
    // to the search field instead of falling out of the menu.
    expect(document.activeElement).toBe(
      document.querySelector("[data-branch-search]"),
    );
    await act(async () => root.unmount());
  });

  test("omits Try again when the picker has no retry handler", async () => {
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={list}
        error={null}
        switchError="Baton Helper is not responding."
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const block = document.querySelector("[data-branch-switch-error]");
    expect(block?.textContent).toContain("Baton Helper is not responding.");
    expect(
      block?.querySelector('[data-action="retry-branch-switch"]'),
    ).toBeNull();
    await act(async () => root.unmount());
  });

  test("shows a dirty blocker but still offers a branch from HEAD", async () => {
    const selected: BranchRow[] = [];
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={{ ...list, changed_files: 2 }}
        error={null}
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={(row: BranchRow) => selected.push(row)}
      />,
    );
    const hint = document.querySelector("[data-branch-hint]");
    expect(hint?.textContent).toBe(
      "Commit or discard 2 changed files before switching branches.",
    );
    expect(
      document
        .querySelector('[data-branch-option="release/1.2"]')
        ?.getAttribute("aria-disabled"),
    ).toBe("true");
    const search = document.querySelector<HTMLInputElement>("[data-branch-search]")!;
    await act(async () => {
      typeInto(search, "topic");
    });
    const create = document.querySelector('[data-action="create-branch"]');
    expect(create?.getAttribute("aria-disabled")).toBeNull();
    await act(async () => {
      create?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(selected).toEqual([{ kind: "create", name: "topic" }]);
    await act(async () => root.unmount());
  });

  test("copies the current branch name without closing the menu", async () => {
    const copied: string[] = [];
    const changes: boolean[] = [];
    Object.defineProperty(dom.window.navigator, "clipboard", {
      configurable: true,
      value: { writeText: async (text: string) => void copied.push(text) },
    });
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={list}
        error={null}
        onOpenChange={(open: boolean) => changes.push(open)}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const copy = document.querySelector<HTMLButtonElement>('[data-action="copy-branch"]');
    expect(copy?.getAttribute("aria-label")).toBe("Copy branch name");
    await act(async () => {
      copy?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(copied).toEqual(["main"]);
    expect(changes).toEqual([]);
    expect(copy?.getAttribute("aria-label")).toBe("Copied");
    await act(async () => root.unmount());
  });

  test("shows relative committed time on other local rows", async () => {
    const committedAt = Math.floor(Date.now() / 1000) - 2 * 60 * 60;
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={{
          ...list,
          branches: [
            { name: "main", current: true, upstream: "origin/main", committed_at: 30 },
            {
              name: "release/1.2",
              current: false,
              upstream: null,
              committed_at: committedAt,
            },
          ],
        }}
        error={null}
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const row = document.querySelector('[data-branch-option="release/1.2"]');
    expect(row?.querySelector(".branch-chip__meta")?.textContent).toBe("2h");
    expect(
      document
        .querySelector('[data-branch-option="main"]')
        ?.querySelector(".branch-chip__meta"),
    ).toBeNull();
    await act(async () => root.unmount());
  });
  test("shows a spinner while the branch list loads and announces the hint", async () => {
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={null}
        loading
        error={null}
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const hint = document.querySelector("[data-branch-hint]");
    expect(hint?.getAttribute("role")).toBe("status");
    expect(hint?.getAttribute("aria-busy")).toBe("true");
    expect(hint?.querySelector("[data-spinner]")).not.toBeNull();
    expect(hint?.textContent).toContain("Loading branches...");
    await act(async () => root.unmount());
  });

  test("shows the plain load error with Try again and keeps the rows", async () => {
    let retried = 0;
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={list}
        error="Baton Helper is not responding."
        onRetryLoad={() => {
          retried += 1;
        }}
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const hint = document.querySelector("[data-branch-hint]");
    const retry = document.querySelector<HTMLButtonElement>(
      '[data-action="retry-branch-list"]',
    );
    expect(hint?.getAttribute("role")).toBe("alert");
    expect(hint?.getAttribute("data-branch-error")).toBe("true");
    expect(hint?.textContent).toContain("Baton Helper is not responding.");
    expect(hint?.querySelector("[data-spinner]")).toBeNull();
    expect(retry).not.toBeNull();
    expect(document.querySelectorAll("[data-branch-option]").length).toBeGreaterThan(0);
    await act(async () => {
      retry?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(retried).toBe(1);
    expect(document.activeElement).toBe(
      document.querySelector("[data-branch-search]"),
    );
    await act(async () => root.unmount());
  });

  test("shows the blocker instead of a load retry when a blocker owns the hint", async () => {
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open
        list={{ ...list, changed_files: 2 }}
        error="Baton Helper is not responding."
        onRetryLoad={() => {}}
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const hint = document.querySelector("[data-branch-hint]");
    expect(hint?.textContent).toContain("Commit or discard 2 changed files");
    expect(hint?.getAttribute("data-branch-error")).toBeNull();
    expect(document.querySelector('[data-action="retry-branch-list"]')).toBeNull();
    await act(async () => root.unmount());
  });

  test("swaps the trigger icon for a spinner while a branch switch runs", async () => {
    const { root, show } = render();
    await show(
      <BranchChip
        branch="main"
        open={false}
        list={list}
        busy
        error={null}
        onOpenChange={() => {}}
        onSearch={() => {}}
        onSelect={() => {}}
      />,
    );
    const trigger = document.querySelector('[data-action="open-branch-menu"]');
    expect(trigger?.getAttribute("aria-busy")).toBe("true");
    expect(trigger?.querySelector("[data-spinner]")).not.toBeNull();
    expect((trigger as HTMLButtonElement | null)?.disabled).toBe(true);
    await act(async () => root.unmount());
  });
});
