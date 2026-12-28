import { describe, expect, test } from "bun:test";
import { anyInteractionVisible, firstNeedsYou } from "../src/workspace/needsYou";
import type { Approval, QuestionRequest } from "../src/workspace/catalog";

function approval(summary: string): Approval {
  return {
    request_id: "approval-1",
    thread_id: "thread-1",
    kind: "command",
    summary,
    choices: [],
  };
}

function question(text: string, header = "Choice"): QuestionRequest {
  return {
    request_id: "question-1",
    thread_id: "thread-1",
    questions: [
      {
        id: "q1",
        header,
        question: text,
        options: [],
        allow_custom: false,
        multi_select: false,
        secret: false,
        single_line: true,
      },
    ],
  };
}

describe("offscreen needs you model", () => {
  test("names the first pending ask, approvals before questions", () => {
    expect(firstNeedsYou([], [])).toBeNull();
    expect(firstNeedsYou([approval("Run the demo command?")], [question("Pick a path")])).toEqual({
      kind: "approval",
      id: "approval-1",
      summary: "Run the demo command?",
    });
    expect(firstNeedsYou([], [question("Pick a path")])).toEqual({
      kind: "question",
      id: "question-1",
      summary: "Pick a path",
    });
  });

  test("collapses whitespace and falls back when the ask text is empty", () => {
    expect(firstNeedsYou([approval("  Run   the\n demo  command? ")], [])?.summary).toBe(
      "Run the demo command?",
    );
    expect(firstNeedsYou([approval("")], [])?.summary).toBe("Approval needed");
    expect(firstNeedsYou([], [question("", "")])?.summary).toBe("Question");
    expect(firstNeedsYou([], [question("", "Choose a branch")])?.summary).toBe(
      "Choose a branch",
    );
  });

  test("only keeps the pill off when an interaction card is in the viewport", () => {
    const viewport = 900;
    expect(anyInteractionVisible([], viewport)).toBe(false);
    expect(anyInteractionVisible([{ top: 920, bottom: 1040 }], viewport)).toBe(false);
    expect(anyInteractionVisible([{ top: -180, bottom: -20 }], viewport)).toBe(false);
    expect(anyInteractionVisible([{ top: 860, bottom: 980 }], viewport)).toBe(true);
    expect(anyInteractionVisible([{ top: -40, bottom: 40 }], viewport)).toBe(true);
    expect(
      anyInteractionVisible(
        [
          { top: 920, bottom: 1040 },
          { top: 120, bottom: 260 },
        ],
        viewport,
      ),
    ).toBe(true);
  });
});
