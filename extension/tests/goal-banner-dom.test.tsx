import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { GoalActionError, GoalBanner } from "../src/workspace/GoalBanner";
import { GoalChip } from "../src/workspace/GoalChip";
import { goalBannerModel } from "../src/workspace/goalModel";

const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', {
  url: "https://example.test",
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

const NOW = Date.parse("2026-12-25T12:05:00.000Z");

describe("goal banner last check DOM", () => {
  test("expanding the banner reveals the last goal check reason", async () => {
    const model = goalBannerModel(
      {
        goal: "Ship the release",
        goal_paused: false,
        goal_status: "active",
        goal_started_at: "2026-12-25T12:00:00.000Z",
        goal_paused_at: null,
        goal_checks: 2,
        goal_last_check: "Verify the test result.",
      },
      NOW,
    );
    if (!model) throw new Error("expected a banner model");
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <GoalBanner model={model} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
      );
    });
    expect(document.querySelector("[data-goal-last-check]")).toBeNull();
    const expand = document.querySelector<HTMLElement>('[data-goal-action="expand"]');
    expect(expand?.getAttribute("aria-expanded")).toBe("false");
    await act(async () => {
      expand?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    const lastCheck = document.querySelector<HTMLElement>("[data-goal-last-check]");
    expect(lastCheck?.textContent).toContain("Last goal check");
    expect(lastCheck?.textContent).toContain("Verify the test result.");
    expect(expand?.getAttribute("aria-expanded")).toBe("true");
    await act(async () => root.unmount());
  });

  test("a goal without a last check reveals no empty section", async () => {
    const model = goalBannerModel(
      {
        goal: "Ship the release",
        goal_paused: false,
        goal_status: "active",
        goal_started_at: "2026-12-25T12:00:00.000Z",
        goal_paused_at: null,
      },
      NOW,
    );
    if (!model) throw new Error("expected a banner model");
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <GoalBanner model={model} onPause={() => {}} onResume={() => {}} onClear={() => {}} />,
      );
    });
    const expand = document.querySelector<HTMLElement>('[data-goal-action="expand"]');
    await act(async () => {
      expand?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(document.querySelector("[data-goal-last-check]")).toBeNull();
    await act(async () => root.unmount());
  });

  test("shows a per-action spinner and aria-busy while a goal action runs", async () => {
    const model = goalBannerModel(
      {
        goal: "Ship the release",
        goal_paused: false,
        goal_status: "active",
        goal_started_at: "2026-12-25T12:00:00.000Z",
        goal_paused_at: null,
      },
      NOW,
    );
    if (!model) throw new Error("expected a banner model");
    const root = createRoot(document.getElementById("root")!);
    const render = (busyAction: "clear" | "pause" | "resume" | null) =>
      act(async () => {
        root.render(
          <GoalBanner
            model={model}
            busy={busyAction !== null}
            busyAction={busyAction}
            onPause={() => {}}
            onResume={() => {}}
            onClear={() => {}}
          />,
        );
      });
    await render("clear");
    const clear = document.querySelector<HTMLElement>('[data-goal-action="clear"]');
    const pause = document.querySelector<HTMLElement>('[data-goal-action="pause"]');
    expect(clear?.getAttribute("aria-busy")).toBe("true");
    expect(clear?.querySelector("[data-spinner]")).not.toBeNull();
    expect(pause?.getAttribute("aria-busy")).toBeNull();
    expect(pause?.querySelector("[data-spinner]")).toBeNull();

    await render("pause");
    expect(clear?.getAttribute("aria-busy")).toBeNull();
    expect(pause?.getAttribute("aria-busy")).toBe("true");
    expect(pause?.querySelector("[data-spinner]")).not.toBeNull();
    expect(clear?.querySelector("[data-spinner]")).toBeNull();

    const pausedModel = goalBannerModel(
      {
        goal: "Ship the release",
        goal_paused: true,
        goal_status: "paused",
        goal_started_at: "2026-12-25T12:00:00.000Z",
        goal_paused_at: "2026-12-25T12:02:00.000Z",
      },
      NOW,
    );
    if (!pausedModel) throw new Error("expected a paused banner model");
    await act(async () => {
      root.render(
        <GoalBanner
          model={pausedModel}
          busy={true}
          busyAction="resume"
          onPause={() => {}}
          onResume={() => {}}
          onClear={() => {}}
        />,
      );
    });
    const resume = document.querySelector<HTMLElement>('[data-goal-action="resume"]');
    expect(resume?.getAttribute("aria-busy")).toBe("true");
    expect(resume?.querySelector("[data-spinner]")).not.toBeNull();
    await act(async () => root.unmount());
  });

  test("a failed goal action shows a plain error with Try again under the banner", async () => {
    const model = goalBannerModel(
      {
        goal: "Ship the release",
        goal_paused: false,
        goal_status: "active",
        goal_started_at: "2026-12-25T12:00:00.000Z",
        goal_paused_at: null,
      },
      NOW,
    );
    if (!model) throw new Error("expected a banner model");
    const root = createRoot(document.getElementById("root")!);
    let retried = 0;
    await act(async () => {
      root.render(
        <GoalBanner
          model={model}
          error="Baton Helper is not responding."
          onRetry={() => {
            retried += 1;
          }}
          onPause={() => {}}
          onResume={() => {}}
          onClear={() => {}}
        />,
      );
    });
    const errorRow = document.querySelector<HTMLElement>("[data-goal-action-error]");
    expect(errorRow?.getAttribute("role")).toBe("alert");
    expect(errorRow?.textContent).toContain("Baton Helper is not responding.");
    expect(errorRow?.textContent).toContain("Try again");
    expect(errorRow?.querySelector('[data-goal-action="clear"]')).toBeNull();
    await act(async () => {
      errorRow
        ?.querySelector<HTMLElement>('[data-action="retry-goal-action"]')
        ?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(retried).toBe(1);
    await act(async () => {
      root.render(
        <GoalBanner
          model={model}
          onPause={() => {}}
          onResume={() => {}}
          onClear={() => {}}
        />,
      );
    });
    expect(document.querySelector("[data-goal-action-error]")).toBeNull();
    await act(async () => root.unmount());
  });

  test("a failed first goal set shows the error row with Try again without a banner", async () => {
    const root = createRoot(document.getElementById("root")!);
    let retried = 0;
    await act(async () => {
      root.render(
        <GoalActionError
          error="Baton Helper is not responding."
          onRetry={() => {
            retried += 1;
          }}
        />,
      );
    });
    const row = document.querySelector<HTMLElement>("[data-goal-action-error]");
    expect(row?.getAttribute("role")).toBe("alert");
    expect(row?.textContent).toContain("Baton Helper is not responding.");
    expect(row?.textContent).toContain("Try again");
    await act(async () => {
      row
        ?.querySelector<HTMLElement>('[data-action="retry-goal-action"]')
        ?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(retried).toBe(1);
    await act(async () => root.unmount());
  });

  test("goal banner actions keep the composer focus on mousedown", async () => {
    const model = goalBannerModel(
      {
        goal: "Ship the release",
        goal_paused: false,
        goal_status: "active",
        goal_started_at: "2026-12-25T12:00:00.000Z",
        goal_paused_at: null,
        goal_checks: 1,
        goal_last_check: "Verify the test result.",
      },
      NOW,
    );
    if (!model) throw new Error("expected a banner model");
    const root = createRoot(document.getElementById("root")!);
    await act(async () => {
      root.render(
        <GoalBanner
          model={model}
          error="Baton Helper is not responding."
          onRetry={() => {}}
          onPause={() => {}}
          onResume={() => {}}
          onClear={() => {}}
        />,
      );
    });
    for (const selector of [
      '[data-goal-action="clear"]',
      '[data-goal-action="pause"]',
      '[data-goal-action="expand"]',
      '[data-action="retry-goal-action"]',
    ]) {
      const button = document.querySelector<HTMLElement>(selector);
      expect(button).not.toBeNull();
      const event = new dom.window.MouseEvent("mousedown", {
        bubbles: true,
        cancelable: true,
      });
      button?.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
    }
    await act(async () => root.unmount());
  });

  test("retrying from the goal menu returns focus to the trigger when the menu closes", async () => {
    const root = createRoot(document.getElementById("root")!);
    let retried = 0;
    const noop = () => {};
    const render = (open: boolean) =>
      act(async () => {
        root.render(
          <GoalChip
            goal={null}
            actionError={open ? "Baton Helper is not responding." : null}
            onRetry={() => {
              retried += 1;
            }}
            open={open}
            onOpenChange={noop}
            onSet={noop}
            onPause={noop}
            onResume={noop}
            onClear={noop}
          />,
        );
      });
    await render(true);
    const retry = document.querySelector<HTMLElement>(
      '[data-goal-menu] [data-action="retry-goal-action"]',
    );
    expect(retry).not.toBeNull();
    await act(async () => {
      retry?.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true }));
    });
    expect(retried).toBe(1);
    await render(false);
    expect(document.activeElement?.getAttribute("data-action")).toBe("open-goal-menu");
    await act(async () => root.unmount());
  });
});
