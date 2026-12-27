import { describe, expect, test } from "bun:test";
import type { Message } from "../src/workspace/catalog";
import {
  formatTurnDuration,
  workingForLabel,
  workedForTurn,
} from "../src/workspace/turnStatus";

function message(
  id: number,
  turn: number,
  role: string,
  created_at: string,
): Message {
  return {
    id,
    turn,
    role,
    provider: "codex",
    model: null,
    text: `${role}-${id}`,
    created_at,
  };
}

describe("turn status clock", () => {
  test("formats seconds, minutes, and hours like Orca's turn bar", () => {
    expect(formatTurnDuration(0)).toBe("0s");
    expect(formatTurnDuration(7.9)).toBe("7s");
    expect(formatTurnDuration(59)).toBe("59s");
    expect(formatTurnDuration(60)).toBe("1m 0s");
    expect(formatTurnDuration(125)).toBe("2m 5s");
    expect(formatTurnDuration(3600)).toBe("1h 0m 0s");
    expect(formatTurnDuration(3725)).toBe("1h 2m 5s");
    expect(formatTurnDuration(Number.NaN)).toBe("0s");
    expect(formatTurnDuration(-4)).toBe("0s");
  });

  test("reads the live elapsed value from the host start stamp", () => {
    const startedAt = "2026-12-25T00:00:00.000Z";
    const now = Date.parse(startedAt) + 7300;
    expect(workingForLabel(startedAt, now)).toBe("7s");
    expect(workingForLabel(startedAt, Date.parse(startedAt) + 65_000)).toBe(
      "1m 5s",
    );
    expect(workingForLabel(startedAt, Date.parse(startedAt) - 5_000)).toBe("0s");
    expect(workingForLabel(null, now)).toBeNull();
    expect(workingForLabel("not-a-date", now)).toBeNull();
    expect(workingForLabel(startedAt, Number.NaN)).toBeNull();
  });

  test("labels only the first assistant row of a settled turn", () => {
    const messages = [
      message(1, 1, "user", "2026-12-25T00:00:00.000Z"),
      message(2, 1, "assistant", "2026-12-25T00:00:04.000Z"),
      message(3, 1, "assistant", "2026-12-25T00:00:09.000Z"),
      message(4, 2, "user", "2026-12-25T00:01:00.000Z"),
      message(5, 2, "assistant", "2026-12-25T00:01:00.200Z"),
    ];
    expect(workedForTurn(messages, messages[1]!)).toBe("9s");
    expect(workedForTurn(messages, messages[2]!)).toBeNull();
    expect(workedForTurn(messages, messages[4]!)).toBeNull();
    expect(workedForTurn(messages, messages[0]!)).toBeNull();
  });

  test("keeps the worked-for label when a reasoning row comes first", () => {
    const messages = [
      message(1, 1, "user", "2026-12-25T00:00:00.000Z"),
      message(2, 1, "reasoning", "2026-12-25T00:00:02.000Z"),
      message(3, 1, "assistant", "2026-12-25T00:00:05.000Z"),
    ];
    expect(workedForTurn(messages, messages[2]!)).toBe("5s");
    expect(workedForTurn(messages, messages[1]!)).toBeNull();
  });
});
