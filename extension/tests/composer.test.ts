import { describe, expect, test } from "bun:test";
import {
  activeFileMention,
  activeSkillMention,
  applyFileMention,
  applySkillMention,
  composerFieldRows,
  composerSelectionKey,
  composerSendState,
  composerTriggerLabel,
  effortsForModel,
  filterModelOptions,
  orderedComposerEfforts,
  pickComposerValue,
  requestedEffort,
  resolveComposerSelection,
  shouldQueueSubmit,
  stepComposerEffort,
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

  test("omits the default sentinel from the wire while keeping explicit efforts", () => {
    expect(requestedEffort("default")).toBeUndefined();
    expect(requestedEffort("  default ")).toBeUndefined();
    expect(requestedEffort("")).toBeUndefined();
    expect(requestedEffort(null)).toBeUndefined();
    expect(requestedEffort("max")).toBe("max");
    expect(requestedEffort(" high ")).toBe("high");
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

  test("narrows efforts to per-model reasoning levels and scopes remembered keys per profile", () => {
    const modelEfforts = {
      "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017": ["default", "low", "high", "max", "persistent"],
      "sample/Amazon-FMR/Ergo": ["default", "low", "medium", "persistent"],
    };
    const selection = resolveComposerSelection(
      {
        models: [
          "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
          "sample/Amazon-FMR/Ergo",
        ],
        current: "sample/deepseek-ai/DeepSeek-V4.1-Flash-1017",
        efforts: ["default", "low", "medium", "high"],
        modelEfforts,
      },
      { model: "sample/Amazon-FMR/Ergo", effort: "max" },
    );
    expect(selection.model).toBe("sample/Amazon-FMR/Ergo");
    expect(selection.efforts).toEqual(["default", "low", "medium", "persistent"]);
    expect(selection.effort).toBe("default");
    expect(
      effortsForModel("unknown-model", ["default", "high"], modelEfforts),
    ).toEqual(["default", "high"]);
    expect(composerSelectionKey("codex", "default")).toBe("codex");
    expect(composerSelectionKey("codex", null)).toBe("codex");
    expect(composerSelectionKey("codex", "litellm-ergo")).toBe("codex/litellm-ergo");
  });

  test("formats the picker trigger labels", () => {
    expect(
      composerTriggerLabel({
        harness: "Codex",
        profile: "litellm-ergo",
        model: "gpt-6.3-astra",
        effort: "high",
      }),
    ).toEqual({
      harness: "Codex",
      profile: "litellm-ergo",
      model: "gpt-6.3-astra",
      effort: "high",
    });
    expect(
      composerTriggerLabel({
        harness: "Codex",
        profile: "default",
        model: "gpt-6.3-astra",
        effort: "high",
      }),
    ).toEqual({
      harness: "Codex",
      profile: "",
      model: "gpt-6.3-astra",
      effort: "high",
    });
    expect(
      composerTriggerLabel({ harness: "", model: "", effort: "default" }),
    ).toEqual({ harness: "Harness", profile: "", model: "Default model", effort: "" });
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
    expect(composerSendState({ ...base, prompt: "hi", attaching: true })).toEqual({
      state: "attaching",
      label: "Attaching...",
      disabled: true,
    });
    expect(composerSendState({ ...base, attaching: true })).toEqual({
      state: "attaching",
      label: "Attaching...",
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

describe("composer effort shortcut", () => {
  const efforts = ["default", "low", "medium", "high"];

  test("steps through effort levels with default leading", () => {
    expect(stepComposerEffort(efforts, "default", 1)).toEqual({
      handled: true,
      next: "low",
    });
    expect(stepComposerEffort(efforts, "low", 1)).toEqual({
      handled: true,
      next: "medium",
    });
    expect(stepComposerEffort(efforts, "low", -1)).toEqual({
      handled: true,
      next: "default",
    });
    expect(stepComposerEffort(efforts, "high", -1)).toEqual({
      handled: true,
      next: "medium",
    });
  });

  test("consumes the key at a boundary without inventing a level", () => {
    expect(stepComposerEffort(efforts, "high", 1)).toEqual({
      handled: true,
      next: null,
    });
    expect(stepComposerEffort(efforts, "default", -1)).toEqual({
      handled: true,
      next: null,
    });
  });

  test("orders reported levels weak to strong with default leading", () => {
    expect(orderedComposerEfforts(["default", "high", "low", "medium"])).toEqual([
      "default",
      "low",
      "medium",
      "high",
    ]);
    expect(stepComposerEffort(["default", "high", "low", "medium"], "low", 1)).toEqual({
      handled: true,
      next: "medium",
    });
    expect(
      stepComposerEffort(["default", "low", "max", "persistent"], "max", 1),
    ).toEqual({
      handled: true,
      next: "persistent",
    });
  });

  test("leaves text selection alone when there is no effort stop to step", () => {
    expect(stepComposerEffort(["default"], "default", 1)).toEqual({
      handled: false,
      next: null,
    });
    expect(stepComposerEffort(efforts, "turbo", 1)).toEqual({
      handled: false,
      next: null,
    });
  });
});

describe("composer @ file mentions", () => {
  test("detects an active @ token at the start or after whitespace and ignores emails", () => {
    expect(activeFileMention("@src/app", 8)).toEqual({
      start: 0,
      end: 8,
      query: "src/app",
    });
    expect(activeFileMention("check @demo", 11)).toEqual({
      start: 6,
      end: 11,
      query: "demo",
    });
    expect(activeFileMention("line one\n@", 10)).toEqual({
      start: 9,
      end: 10,
      query: "",
    });
    expect(activeFileMention("email user@example.com", 22)).toBeNull();
    expect(activeFileMention("check @demo next", 16)).toBeNull();
  });

  test("replaces the active @ token cleanly and advances the cursor", () => {
    const mention = activeFileMention("review @dem", 11);
    expect(mention).not.toBeNull();
    expect(applyFileMention("review @dem", mention!, "demo.txt")).toEqual({
      prompt: "review @demo.txt ",
      cursor: 17,
    });
    const mid = activeFileMention("review @dem please", 11);
    expect(applyFileMention("review @dem please", mid!, "demo.txt")).toEqual({
      prompt: "review @demo.txt please",
      cursor: 16,
    });
  });
});

describe("composer $ skill mentions", () => {
  test("detects an active $ token after whitespace and ignores shell forms", () => {
    expect(activeSkillMention("$review", 7)).toEqual({
      start: 0,
      end: 7,
      query: "review",
    });
    expect(activeSkillMention("use $codex-fixture", 18)).toEqual({
      start: 4,
      end: 18,
      query: "codex-fixture",
    });
    expect(activeSkillMention("line one\n$", 10)).toEqual({
      start: 9,
      end: 10,
      query: "",
    });
    expect(activeSkillMention("$namespace:skill_name-2", 23)).toEqual({
      start: 0,
      end: 23,
      query: "namespace:skill_name-2",
    });
    expect(activeSkillMention("use $home", 9)).toEqual({
      start: 4,
      end: 9,
      query: "home",
    });
    expect(activeSkillMention("echo $HOME", 10)).toBeNull();
    expect(activeSkillMention("echo $PATH", 10)).toBeNull();
    expect(activeSkillMention("echo $5", 7)).toBeNull();
    expect(activeSkillMention("echo $(pwd)", 11)).toBeNull();
    expect(activeSkillMention("echo $foo/bar", 13)).toBeNull();
    expect(activeSkillMention("echo $foo$bar", 13)).toBeNull();
    expect(activeSkillMention("costs$5", 7)).toBeNull();
  });

  test("replaces the active $ token cleanly and advances the cursor", () => {
    const mention = activeSkillMention("use $cod", 8);
    expect(mention).not.toBeNull();
    expect(applySkillMention("use $cod", mention!, "codex-fixture")).toEqual({
      prompt: "use $codex-fixture ",
      cursor: 19,
    });
    const mid = activeSkillMention("use $cod please", 8);
    expect(applySkillMention("use $cod please", mid!, "codex-fixture")).toEqual({
      prompt: "use $codex-fixture please",
      cursor: 18,
    });
  });
});
