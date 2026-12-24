import { describe, expect, test } from "bun:test";
import {
  permissionHint,
  permissionLabel,
  permissionOption,
  permissionOptionsForCeiling,
} from "../src/workspace/permissions";

describe("permission modes", () => {
  test("uses the T3 labels for Baton permission modes", () => {
    expect(permissionLabel("plan")).toBe("Plan");
    expect(permissionLabel("default")).toBe("Supervised");
    expect(permissionLabel("acceptEdits")).toBe("Auto-accept edits");
    expect(permissionLabel("bypassPermissions")).toBe("Full access");
    expect(permissionLabel("unknown")).toBe("Supervised");
    expect(permissionOption(undefined).mode).toBe("default");
  });

  test("disables modes above the host grant ceiling with a reason", () => {
    const options = permissionOptionsForCeiling("default");
    expect(options.map((option) => option.mode)).toEqual([
      "plan",
      "default",
      "acceptEdits",
      "bypassPermissions",
    ]);
    expect(options[0]?.disabledReason).toBeUndefined();
    expect(options[1]?.disabledReason).toBeUndefined();
    expect(options[2]?.disabledReason).toBe("Above the host grant ceiling (Supervised).");
    expect(options[3]?.disabledReason).toBe("Above the host grant ceiling (Supervised).");
  });

  test("opens more modes when the grant ceiling is higher", () => {
    const accept = permissionOptionsForCeiling("acceptEdits");
    expect(accept[2]?.disabledReason).toBeUndefined();
    expect(accept[3]?.disabledReason).toBe("Above the host grant ceiling (Auto-accept edits).");
    const plan = permissionOptionsForCeiling("plan");
    expect(plan[0]?.disabledReason).toBeUndefined();
    expect(plan[1]?.disabledReason).toBe("Above the host grant ceiling (Plan).");
    expect(plan[2]?.disabledReason).toBe("Above the host grant ceiling (Plan).");
  });

  test("treats a missing or unknown ceiling like the supervised default", () => {
    const options = permissionOptionsForCeiling("nonsense");
    expect(options[1]?.disabledReason).toBeUndefined();
    expect(options[2]?.disabledReason).toBe("Above the host grant ceiling (Supervised).");
    expect(options[0]?.disabledReason).toBeUndefined();
  });

  test("reports a ceiling reason as the hint for a disabled mode", () => {
    const options = permissionOptionsForCeiling("default");
    expect(permissionHint(options, "plan")).toContain("Read-only");
    expect(permissionHint(options, "acceptEdits")).toContain("grant ceiling");
    expect(permissionHint(options, "missing")).toContain("Ask before commands");
  });
});
