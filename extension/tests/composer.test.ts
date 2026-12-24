import { describe, expect, test } from "bun:test";
import {
  pickComposerValue,
  resolveComposerSelection,
} from "../src/workspace/composer";

describe("composer selection", () => {
  test("keeps a configured current model selectable when the catalog omits it", () => {
    const selection = resolveComposerSelection({
      models: ["claude-opus-5-5", "claude-sonnet-5-5"],
      current: "custom-gateway-model",
      efforts: ["default", "low", "high"],
    });
    expect(selection.models).toEqual([
      "custom-gateway-model",
      "claude-opus-5-5",
      "claude-sonnet-5-5",
    ]);
    expect(selection.model).toBe("custom-gateway-model");
    expect(selection.effort).toBe("default");
  });

  test("prefers a remembered model and effort when both are offered", () => {
    const selection = resolveComposerSelection(
      {
        models: ["claude-opus-5-5", "claude-sonnet-5-5"],
        current: "claude-opus-5-5",
        efforts: ["default", "low", "high"],
      },
      { model: "claude-sonnet-5-5", effort: "high" },
    );
    expect(selection.model).toBe("claude-sonnet-5-5");
    expect(selection.effort).toBe("high");
  });

  test("falls back when a remembered choice is gone", () => {
    expect(
      resolveComposerSelection(
        {
          models: ["gpt-6.3-astra", "gpt-6.1-sol"],
          current: "gpt-6.1-sol",
          efforts: ["default", "high"],
        },
        { model: "claude-sonnet-5-5", effort: "max" },
      ),
    ).toEqual({
      models: ["gpt-6.3-astra", "gpt-6.1-sol"],
      model: "gpt-6.1-sol",
      efforts: ["default", "high"],
      effort: "default",
    });
    expect(pickComposerValue(["default"], null)).toBe("default");
    expect(pickComposerValue([], "high")).toBe("high");
  });
});
