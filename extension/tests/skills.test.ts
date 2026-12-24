import { describe, expect, test } from "bun:test";
import type { LocalImportReport } from "../src/workspace/catalog";
import {
  filterHarnessConfigs,
  filterLocalSkills,
  filterMcpServers,
  localStateCounts,
  mcpAdoptionSource,
} from "../src/workspace/skills";

const report: LocalImportReport = {
  sessions_found: 1,
  sessions_imported: 0,
  sessions_already_present: 1,
  sessions_failed: [],
  threads: [],
  mcp_servers_found: 2,
  mcp_servers: ["fixture-mcp", "cursor-fixture"],
  mcp_adopted: ["fixture-mcp (Codex)"],
  mcp_skipped: ["cursor-fixture: already present"],
  mcp_error: null,
  skills_found: 2,
  skills: [
    {
      name: "codex-fixture",
      source: "Codex",
      path: "/home/codex/skills/codex-fixture/SKILL.md",
      description: "Codex search helper",
    },
    {
      name: "local-fixture",
      source: "Claude Code",
      path: "/home/claude/skills/local-fixture/SKILL.md",
      description: null,
    },
  ],
  settings: [
    {
      provider: "codex",
      supported: true,
      configured: true,
      model: "gpt-fixture",
      auth_mode: "api",
      permission_mode: null,
      api_key_present: true,
    },
    {
      provider: "claude",
      supported: true,
      configured: false,
      model: null,
      auth_mode: null,
      permission_mode: null,
      api_key_present: false,
    },
  ],
  diagnostics: [],
};

describe("skills and MCP surface", () => {
  test("searches skill names, descriptions, sources, and paths", () => {
    expect(filterLocalSkills(report.skills, "search").map((skill) => skill.name)).toEqual([
      "codex-fixture",
    ]);
    expect(filterLocalSkills(report.skills, "claude").map((skill) => skill.name)).toEqual([
      "local-fixture",
    ]);
    expect(filterLocalSkills(report.skills, "  ")).toHaveLength(2);
  });

  test("searches MCP names and harness config fields", () => {
    expect(filterMcpServers(report.mcp_servers, "cursor")).toEqual(["cursor-fixture"]);
    expect(filterHarnessConfigs(report.settings, "gpt-fixture")).toHaveLength(1);
    expect(filterHarnessConfigs(report.settings, "api")).toHaveLength(1);
  });

  test("counts local state and extracts adoption sources", () => {
    expect(localStateCounts(report)).toEqual({
      skills: 2,
      mcpServers: 2,
      adopted: 1,
      skipped: 1,
      configuredHarnesses: 1,
      harnesses: 2,
      diagnostics: 0,
    });
    expect(mcpAdoptionSource("fixture-mcp", report.mcp_adopted)).toBe("Codex");
    expect(mcpAdoptionSource("missing", report.mcp_adopted)).toBeNull();
  });
});
