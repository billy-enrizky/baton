import type { Message } from "./catalog";
import type { SubagentRunItem } from "./subagentRunModel";

/// A settled tool row's marker carried the outcome when the host stored it.
export type ToolStatus = "done" | "failed" | "declined" | "stopped";

export type ToolParts = {
  marker: string;
  status: ToolStatus;
  tool: string;
  displayName: string;
  detail: string;
  preview: string;
};

const STATUS_MARKERS: ReadonlyArray<[string, ToolStatus]> = [
  ["✓", "done"],
  ["✗", "failed"],
  ["⊘", "declined"],
  ["■", "stopped"],
];

const TOOL_NAMES: Record<string, string> = {
  shell: "Terminal",
};

/// The Codex app names a shell call "Terminal"; other harnesses already name
/// their tools, so only the generic adapter name needs a display word.
export function toolDisplayName(tool: string) {
  const name = tool.trim();
  if (!name) return "Tool";
  return TOOL_NAMES[name.toLowerCase()] ?? name;
}

export function toolStatusWord(status: ToolStatus) {
  switch (status) {
    case "done":
      return "Completed";
    case "failed":
      return "Failed";
    case "declined":
      return "Declined";
    case "stopped":
      return "Stopped";
  }
}

/// The stored tool row is `"<marker> <tool> <detail>"`, where the detail may
/// hold newlines from a multiline command. A row written before the markers
/// existed reads as stopped, which is how the TUI paints it too.
export function parseToolMessage(text: string): ToolParts {
  const trimmed = text.trim();
  let marker = "•";
  let status: ToolStatus = "stopped";
  let label = trimmed;
  for (const [symbol, state] of STATUS_MARKERS) {
    if (trimmed.startsWith(`${symbol} `)) {
      marker = symbol;
      status = state;
      label = trimmed.slice(symbol.length + 1).trim();
      break;
    }
  }
  const space = label.search(/\s/);
  const tool = space === -1 ? label : label.slice(0, space);
  const detail = space === -1 ? "" : label.slice(space + 1).trim();
  return {
    marker,
    status,
    tool,
    displayName: toolDisplayName(tool),
    detail,
    preview: previewText(detail),
  };
}

/// A collapsed row is one line, so embedded newlines and runs of spaces
/// become one space. The expanded box keeps the stored detail verbatim.
export function previewText(text: string) {
  return text.replace(/\s+/g, " ").trim();
}

export type ToolCall = {
  message: Message;
  parts: ToolParts;
};

export type ToolGroup = {
  key: string;
  turn: number;
  calls: ToolCall[];
};

export type TranscriptItem =
  | SubagentRunItem
  | { kind: "tool-group"; group: ToolGroup };

/// Consecutive tool rows of one turn read as one collapsed run: the Codex
/// app's `17 tool calls` row. Any other row ends the run.
export function groupToolMessages(items: SubagentRunItem[]): TranscriptItem[] {
  const grouped: TranscriptItem[] = [];
  let current: ToolGroup | null = null;
  for (const item of items) {
    if (item.kind === "message" && item.message.role === "tool") {
      const call: ToolCall = {
        message: item.message,
        parts: parseToolMessage(item.message.text),
      };
      if (current && current.turn === item.message.turn) {
        current.calls.push(call);
        continue;
      }
      current = { key: `${item.message.turn}:${item.message.id}`, turn: item.message.turn, calls: [call] };
      grouped.push({ kind: "tool-group", group: current });
      continue;
    }
    current = null;
    grouped.push(item);
  }
  return grouped;
}

export function toolGroupSummary(group: ToolGroup) {
  const count = group.calls.length;
  const first = group.calls[0];
  let failed = 0;
  for (const call of group.calls) {
    if (call.parts.status === "failed") failed += 1;
  }
  return {
    count,
    countLabel: `${count} ${count === 1 ? "tool call" : "tool calls"}`,
    tool: first?.parts.displayName ?? "Tool",
    preview: first?.parts.preview ?? "",
    failed,
  };
}
