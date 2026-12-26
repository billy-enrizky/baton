import { afterAll, describe, expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { GoalBanner } from "../src/workspace/GoalBanner";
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
});
