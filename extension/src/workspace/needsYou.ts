import type { Approval, QuestionRequest } from "./catalog";

export type NeedsYouKind = "approval" | "question";

export type NeedsYouAsk = {
  kind: NeedsYouKind;
  id: string;
  summary: string;
};

function oneLine(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

/// The first pending ask, approvals before questions to match the order the
/// interaction cards render in. The summary is the card's first line.
export function firstNeedsYou(
  approvals: readonly Approval[],
  questions: readonly QuestionRequest[],
): NeedsYouAsk | null {
  const approval = approvals[0];
  if (approval) {
    return {
      kind: "approval",
      id: approval.request_id,
      summary: oneLine(approval.summary) || "Approval needed",
    };
  }
  const question = questions[0];
  if (question) {
    const prompt = question.questions[0];
    return {
      kind: "question",
      id: question.request_id,
      summary: oneLine(prompt?.question || prompt?.header || "") || "Question",
    };
  }
  return null;
}

/// True when at least one interaction card intersects the viewport. The
/// floating wide-screen inspector is always visible, so it never raises the
/// offscreen pill; inline cards do while the reader is scrolled away.
export function anyInteractionVisible(
  boxes: readonly { top: number; bottom: number }[],
  viewportHeight: number,
): boolean {
  return boxes.some((box) => box.bottom > 0 && box.top < viewportHeight);
}
