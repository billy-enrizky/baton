export type HostUsage = {
  turns: number;
  input_tokens: number;
  output_tokens: number;
  cost_usd: number;
};

export type UsageStatusChip = {
  state: "configure" | "summary";
  label: string;
  detail: string;
};

function finiteNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

/// Reads the host status usage block, rejecting a missing or malformed one so
/// the status bar never renders a guess.
export function parseHostUsage(value: unknown): HostUsage | null {
  if (!value || typeof value !== "object") return null;
  const entry = value as Record<string, unknown>;
  const turns = finiteNumber(entry.turns);
  if (turns === null || turns < 0) return null;
  return {
    turns,
    input_tokens: finiteNumber(entry.input_tokens) ?? 0,
    output_tokens: finiteNumber(entry.output_tokens) ?? 0,
    cost_usd: finiteNumber(entry.cost_usd) ?? 0,
  };
}

function compactTokens(count: number): string {
  const trimmed = (value: number) => value.toFixed(1).replace(/\.0$/, "");
  if (count >= 1_000_000) return `${trimmed(count / 1_000_000)}m`;
  if (count >= 1_000) return `${trimmed(count / 1_000)}k`;
  return String(count);
}

function formatCost(cost: number): string {
  return cost < 0.01 ? `$${cost.toFixed(4)}` : `$${cost.toFixed(2)}`;
}

/// Mirrors Orca's status-bar usage entry: an empty host shows the setup
/// prompt, and a host with recorded turns shows the running total.
export function usageStatusChip(usage: HostUsage | null): UsageStatusChip | null {
  if (!usage) return null;
  if (usage.turns <= 0) {
    return {
      state: "configure",
      label: "Configure usage tracking",
      detail: "Connect a harness account in Settings to track token usage and cost here.",
    };
  }
  const tokens = usage.input_tokens + usage.output_tokens;
  const amount = usage.cost_usd > 0 ? formatCost(usage.cost_usd) : `${compactTokens(tokens)} tokens`;
  const turns = usage.turns === 1 ? "1 turn" : `${usage.turns} turns`;
  const cost = usage.cost_usd > 0 ? `, ${formatCost(usage.cost_usd)}` : "";
  return {
    state: "summary",
    label: `Usage ${amount}`,
    detail: `${turns}, ${compactTokens(usage.input_tokens)} input tokens, ${compactTokens(usage.output_tokens)} output tokens${cost}`,
  };
}
