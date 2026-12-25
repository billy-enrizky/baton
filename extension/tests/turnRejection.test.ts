import { describe, expect, test } from "bun:test";
import {
  freshTurnRejection,
  turnRejectionNotice,
} from "../src/workspace/turnRejection";

describe("turn rejection", () => {
  test("only a rejection newer than the last handled sequence is fresh", () => {
    const rejection = {
      seq: 4,
      reason: "a turn is already running for this thread",
      retry: false,
    };
    expect(freshTurnRejection(rejection, 3)).toEqual({
      seq: 4,
      reason: "a turn is already running for this thread",
      retry: false,
    });
    expect(freshTurnRejection(rejection, 4)).toBeNull();
    expect(freshTurnRejection(rejection, 5)).toBeNull();
  });

  test("a missing, malformed, or empty rejection is ignored", () => {
    expect(freshTurnRejection(null, 0)).toBeNull();
    expect(freshTurnRejection(undefined, 0)).toBeNull();
    expect(freshTurnRejection({ seq: Number.NaN, reason: "refused" }, 0)).toBeNull();
    expect(freshTurnRejection({ seq: 0, reason: "refused" }, 0)).toBeNull();
    expect(freshTurnRejection({ seq: 2, reason: "   " }, 0)).toBeNull();
    expect(
      freshTurnRejection(
        { seq: 2, reason: " the thread harness changed ", retry: true },
        1,
      ),
    ).toEqual({
      seq: 2,
      reason: "the thread harness changed",
      retry: true,
    });
  });

  test("the notice keeps the host reason and names the restored prompt only when it went back", () => {
    const rejection = {
      seq: 7,
      reason: "a turn is already running for this thread",
      retry: false,
    };
    expect(turnRejectionNotice(rejection, true)).toBe(
      "Turn not started: a turn is already running for this thread. The message is back in the prompt.",
    );
    expect(turnRejectionNotice(rejection, false)).toBe(
      "Turn not started: a turn is already running for this thread",
    );
    expect(turnRejectionNotice({ seq: 1, reason: "  " }, false)).toBe(
      "Turn not started: the host refused the turn",
    );
  });
});
