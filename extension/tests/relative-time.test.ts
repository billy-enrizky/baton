import { describe, expect, test } from "bun:test";
import { formatRelativeTime } from "../src/workspace/relativeTime";

const NOW = Date.parse("2026-12-24T12:00:00.000Z");

describe("relative thread time", () => {
  test("formats now, minutes, hours, and days", () => {
    expect(formatRelativeTime("2026-12-24T11:59:30.000Z", NOW)).toBe("now");
    expect(formatRelativeTime("2026-12-24T11:36:00.000Z", NOW)).toBe("24m");
    expect(formatRelativeTime("2026-12-24T10:00:00.000Z", NOW)).toBe("2h");
    expect(formatRelativeTime("2026-12-21T12:00:00.000Z", NOW)).toBe("3d");
  });

  test("handles a missing, invalid, or future timestamp", () => {
    expect(formatRelativeTime(undefined, NOW)).toBe("");
    expect(formatRelativeTime("", NOW)).toBe("");
    expect(formatRelativeTime("not a date", NOW)).toBe("");
    expect(formatRelativeTime("2026-12-24T13:00:00.000Z", NOW)).toBe("now");
  });
});
