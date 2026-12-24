import { describe, expect, test } from "bun:test";
import type { ScheduleRow } from "../src/workspace/catalog";
import {
  filterSchedules,
  formatScheduleTimestamp,
  scheduleCounts,
  scheduleRunSource,
  scheduleThreadLabel,
  validateScheduleForm,
} from "../src/workspace/automations";

const schedules: ScheduleRow[] = [
  {
    id: "one",
    thread_id: "thread-1",
    thread_title: "Checkout work",
    prompt: "Run the nightly tests",
    expression: "0 2 * * *",
    next_run_at: "2026-12-24T02:00:00.000Z",
    last_run_at: null,
    created_at: "2026-12-23T02:00:00.000Z",
    enabled: true,
    claimed_at: null,
  },
  {
    id: "two",
    thread_id: "thread-2",
    thread_title: null,
    prompt: "Summarize open issues",
    expression: "0 9 * * 1",
    next_run_at: "2026-12-28T09:00:00.000Z",
    last_run_at: "2026-12-21T09:00:00.000Z",
    created_at: "2026-12-20T09:00:00.000Z",
    enabled: false,
    claimed_at: null,
  },
];

describe("automations surface", () => {
  test("filters by prompt, expression, thread, and status", () => {
    expect(filterSchedules(schedules, "nightly").map((row) => row.id)).toEqual(["one"]);
    expect(filterSchedules(schedules, "0 9").map((row) => row.id)).toEqual(["two"]);
    expect(filterSchedules(schedules, "paused").map((row) => row.id)).toEqual(["two"]);
    expect(filterSchedules(schedules, "  ")).toHaveLength(2);
  });

  test("counts active and paused schedules", () => {
    expect(scheduleCounts(schedules)).toEqual({ total: 2, active: 1, paused: 1 });
  });

  test("validates thread, cron field count, and prompt", () => {
    expect(
      validateScheduleForm({ thread: "", cron: "*/15 * * * *", prompt: "x" }),
    ).toContain("thread");
    expect(
      validateScheduleForm({ thread: "thread-1", cron: "* * *", prompt: "x" }),
    ).toContain("five cron fields");
    expect(
      validateScheduleForm({ thread: "thread-1", cron: "*/15 * * * *", prompt: "" }),
    ).toContain("prompt");
    expect(
      validateScheduleForm({
        thread: "thread-1",
        cron: "*/15 * * * *",
        prompt: "check",
      }),
    ).toBeNull();
  });

  test("resolves thread labels and formats timestamps", () => {
    expect(scheduleThreadLabel(schedules[0]!, [])).toBe("Checkout work");
    expect(scheduleThreadLabel(schedules[1]!, [])).toBe("thread-2");
    expect(formatScheduleTimestamp(null)).toBe("Never");
    expect(formatScheduleTimestamp("not-a-date")).toBe("not-a-date");
  });

  test("names the schedule a run came from and tolerates a removed one", () => {
    const run = {
      id: "run-1",
      schedule_id: "one",
      thread_id: "thread-1",
      trigger: "manual",
      status: "submitted",
      fired_for: null,
      error: null,
      created_at: "2026-12-24T02:00:00.000Z",
    };
    expect(scheduleRunSource(run, schedules)).toEqual({
      exists: true,
      prompt: "Run the nightly tests",
      expression: "0 2 * * *",
      threadTitle: "Checkout work",
    });
    expect(
      scheduleRunSource({ ...run, schedule_id: "gone" }, schedules),
    ).toEqual({ exists: false, prompt: "", expression: "", threadTitle: "" });
  });
});
