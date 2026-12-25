import { describe, expect, test } from "bun:test";
import { parseHostUsage, usageStatusChip } from "../src/workspace/usage";

describe("usage status chip", () => {
  test("parses the host usage block and rejects malformed values", () => {
    expect(parseHostUsage(undefined)).toBeNull();
    expect(parseHostUsage({ turns: "2" })).toBeNull();
    expect(parseHostUsage({ turns: -1 })).toBeNull();
    expect(parseHostUsage({ turns: 2, input_tokens: 120, output_tokens: 60, cost_usd: 0.25 })).toEqual({
      turns: 2,
      input_tokens: 120,
      output_tokens: 60,
      cost_usd: 0.25,
    });
    expect(parseHostUsage({ turns: 1 })).toEqual({
      turns: 1,
      input_tokens: 0,
      output_tokens: 0,
      cost_usd: 0,
    });
  });

  test("shows the configure prompt when the host has no recorded turns", () => {
    const chip = usageStatusChip({ turns: 0, input_tokens: 0, output_tokens: 0, cost_usd: 0 });
    expect(chip?.state).toBe("configure");
    expect(chip?.label).toBe("Configure usage tracking");
    expect(usageStatusChip(null)).toBeNull();
  });

  test("shows a cost summary when the host reports cost", () => {
    const chip = usageStatusChip({ turns: 2, input_tokens: 150, output_tokens: 50, cost_usd: 0.25 });
    expect(chip?.state).toBe("summary");
    expect(chip?.label).toBe("Usage $0.25");
    expect(chip?.detail).toBe("2 turns, 150 input tokens, 50 output tokens, $0.25");
    expect(
      usageStatusChip({ turns: 1, input_tokens: 10, output_tokens: 5, cost_usd: 0.004 })?.label,
    ).toBe("Usage $0.0040");
  });

  test("falls back to compact tokens when the host reports no cost", () => {
    const chip = usageStatusChip({ turns: 3, input_tokens: 1200, output_tokens: 60, cost_usd: 0 });
    expect(chip?.state).toBe("summary");
    expect(chip?.label).toBe("Usage 1.3k tokens");
    expect(chip?.detail).toBe("3 turns, 1.2k input tokens, 60 output tokens");
    expect(
      usageStatusChip({ turns: 1, input_tokens: 120, output_tokens: 60, cost_usd: 0 })?.label,
    ).toBe("Usage 180 tokens");
  });
});
