import { describe, expect, test } from "bun:test";
import {
  composerFieldRows,
  composerSendState,
  composerTriggerLabel,
  filterModelOptions,
  pickComposerValue,
  resolveComposerSelection,
  shouldQueueSubmit,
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

  test("filters picker models by case-insensitive substring", () => {
    const models = ["gpt-6.3-astra", "gpt-6.1-sol", "claude-opus-5-5"];
    expect(filterModelOptions(models, "  SOL ")).toEqual(["gpt-6.1-sol"]);
    expect(filterModelOptions(models, "gpt")).toEqual(["gpt-6.3-astra", "gpt-6.1-sol"]);
    expect(filterModelOptions(models, "")).toBe(models);
    expect(filterModelOptions(models, "missing")).toEqual([]);
  });

  test("formats the picker trigger labels", () => {
    expect(
      composerTriggerLabel({ harness: "Codex", model: "gpt-6.3-astra", effort: "high" }),
    ).toEqual({ harness: "Codex", model: "gpt-6.3-astra", effort: "high" });
    expect(
      composerTriggerLabel({ harness: "", model: "", effort: "default" }),
    ).toEqual({ harness: "Harness", model: "Default model", effort: "" });
  });

  test("resolves the primary send state and label", () => {
    const base = {
      prompt: "",
      sending: false,
      handoffBusy: false,
      handoffPending: false,
      turnRunning: false,
      queueLength: 0,
    };
    expect(composerSendState(base)).toEqual({
      state: "ready",
      label: "Send prompt",
      disabled: true,
    });
    expect(composerSendState({ ...base, prompt: "hi" })).toEqual({
      state: "ready",
      label: "Send prompt",
      disabled: false,
    });
    expect(composerSendState({ ...base, turnRunning: true })).toEqual({
      state: "running",
      label: "Turn running...",
      disabled: true,
    });
    expect(composerSendState({ ...base, turnRunning: true, prompt: "more" })).toEqual({
      state: "queue",
      label: "Queue prompt",
      disabled: false,
    });
    expect(composerSendState({ ...base, queueLength: 1, prompt: "more" })).toEqual({
      state: "queue",
      label: "Queue prompt",
      disabled: false,
    });
    expect(composerSendState({ ...base, prompt: "hi", handoffBusy: true })).toEqual({
      state: "handoff",
      label: "Checking handoff...",
      disabled: true,
    });
    expect(composerSendState({ ...base, prompt: "hi", sending: true })).toEqual({
      state: "sending",
      label: "Starting...",
      disabled: true,
    });
    expect(composerSendState({ ...base, prompt: "hi", handoffPending: true })).toEqual({
      state: "ready",
      label: "Send prompt",
      disabled: true,
    });
  });
});

describe("composer field rows", () => {
  test("a clicked box is the long rectangle even with an empty draft", () => {
    expect(composerFieldRows(true, "")).toBe(8);
    expect(composerFieldRows(true, "one line")).toBe(8);
  });

  test("a compact box follows its draft lines up to the expanded height", () => {
    expect(composerFieldRows(false, "")).toBe(1);
    expect(composerFieldRows(false, "one line")).toBe(1);
    expect(composerFieldRows(false, "one\ntwo\nthree")).toBe(3);
    expect(composerFieldRows(false, Array(12).fill("line").join("\n"))).toBe(8);
  });

  test("queues only when a turn is active, pending submit, or queued", () => {
    expect(
      shouldQueueSubmit({ turnRunning: false, pendingSubmit: false, queueLength: 0 }),
    ).toBe(false);
    expect(
      shouldQueueSubmit({ turnRunning: true, pendingSubmit: false, queueLength: 0 }),
    ).toBe(true);
    expect(
      shouldQueueSubmit({ turnRunning: false, pendingSubmit: true, queueLength: 0 }),
    ).toBe(true);
    expect(
      shouldQueueSubmit({ turnRunning: false, pendingSubmit: false, queueLength: 1 }),
    ).toBe(true);
  });
});
