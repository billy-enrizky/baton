import { describe, expect, test } from "bun:test";
import type {
  LocalImportReport,
  McpSyncResult,
  SkillTarget,
} from "../src/workspace/catalog";
import {
  defaultMcpSyncHarnesses,
  defaultSkillPublishTarget,
  filterHarnessConfigs,
  filterLocalSkills,
  filterMcpServers,
  filterMentionSkills,
  isInsertableSkillName,
  mcpRestoreSummary,
  localStateCounts,
  mcpAdoptionSource,
  mcpSyncHarnessLabel,
  mcpSyncSummary,
  skillPublishSummary,
  skillSourceLabel,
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
      user_invocable: true,
    },
    {
      name: "local-fixture",
      source: "Claude Code",
      path: "/home/claude/skills/local-fixture/SKILL.md",
      description: null,
      user_invocable: true,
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

  test("defaults MCP sync to every writable harness", () => {
    expect(defaultMcpSyncHarnesses()).toEqual(["claude", "codex", "opencode"]);
    expect(mcpSyncHarnessLabel("opencode")).toBe("OpenCode");
    expect(mcpSyncHarnessLabel("custom")).toBe("custom");
  });

  test("summarizes MCP sync changes, no-ops, backups, skips, and errors", () => {
    const changed: McpSyncResult = {
      servers: ["fixture-mcp", "cursor-fixture"],
      harnesses: [
        {
          harness: "claude",
          path: "/tmp/.claude.json",
          servers: ["fixture-mcp", "cursor-fixture"],
          changed: true,
          backup: "/tmp/.claude.json.bak",
          error: null,
        },
        {
          harness: "codex",
          path: "/tmp/config.toml",
          servers: ["fixture-mcp", "cursor-fixture"],
          changed: true,
          backup: "/tmp/config.toml.bak",
          error: null,
        },
        {
          harness: "opencode",
          path: "/tmp/opencode.json",
          servers: ["fixture-mcp", "cursor-fixture"],
          changed: false,
          backup: null,
          error: null,
        },
      ],
      skipped: [{ name: "skipped", reason: "missing env", keep_existing: true }],
    };
    expect(mcpSyncSummary(changed)).toEqual({
      tone: "ok",
      message:
        "Synced 2 servers (updated Claude Code, Codex; already in sync: OpenCode). 2 backups kept beside changed configs. 1 server skipped.",
    });

    const failed: McpSyncResult = {
      servers: ["fixture-mcp"],
      harnesses: [
        {
          harness: "codex",
          path: "/tmp/config.toml",
          servers: [],
          changed: false,
          backup: null,
          error: "refusing to edit symlink",
        },
      ],
      skipped: [],
    };
    expect(mcpSyncSummary(failed)).toEqual({
      tone: "error",
      message: "Synced 1 server (failed: Codex (refusing to edit symlink))",
    });
  });

  test("defaults skill publish to the other primary harness", () => {
    const targets: SkillTarget[] = [
      { id: "claude", root: "/home/.claude/skills" },
      { id: "codex", root: "/home/.codex/skills" },
      { id: "cursor", root: "/home/.cursor/skills" },
    ];
    expect(defaultSkillPublishTarget("claude", targets)).toBe("codex");
    expect(defaultSkillPublishTarget("codex", targets)).toBe("claude");
    expect(defaultSkillPublishTarget("cursor", targets)).toBe("claude");
    expect(
      defaultSkillPublishTarget("claude", [
        { id: "claude", root: "/home/.claude/skills" },
        { id: "cursor", root: "/home/.cursor/skills" },
      ]),
    ).toBe("cursor");
    expect(defaultSkillPublishTarget("claude", [])).toBe("");
  });

  test("summarizes published and already published skills", () => {
    const label = (id: string) => (id === "codex" ? "Codex" : id);
    expect(
      skillPublishSummary(
        {
          skill: "local-fixture",
          from: "claude",
          to: "codex",
          destination: "/home/.codex/skills/local-fixture",
          published: true,
          already_published: false,
        },
        label,
      ),
    ).toBe("Published local-fixture to Codex: /home/.codex/skills/local-fixture");
    expect(
      skillPublishSummary(
        {
          skill: "local-fixture",
          from: "claude",
          to: "codex",
          destination: "/home/.codex/skills/local-fixture",
          published: false,
          already_published: true,
        },
        label,
      ),
    ).toBe(
      "local-fixture is already published in Codex; existing copy left untouched (/home/.codex/skills/local-fixture)",
    );
    expect(
      skillPublishSummary(
        {
          skill: "local-fixture",
          from: "claude",
          to: "codex",
          destination: "/home/.codex/skills/local-fixture",
          published: false,
          already_published: false,
          updated: true,
        },
        label,
      ),
    ).toBe("Updated local-fixture in Codex: /home/.codex/skills/local-fixture");
  });

  test("summarizes a backup restore with harness labels and errors", () => {
    const ok = mcpRestoreSummary({
      harnesses: [
        { harness: "claude", path: "/a", restored: true, error: null },
        { harness: "codex", path: "/b", restored: true, error: null },
        { harness: "opencode", path: "/c", restored: false, error: "no backup at /c.bak" },
      ],
    });
    expect(ok.tone).toBe("error");
    expect(ok.message).toContain("Restored harness configs from backup");
    expect(ok.message).toContain("restored Claude Code, Codex");
    expect(ok.message).toContain("OpenCode (no backup at /c.bak)");
    const clean = mcpRestoreSummary({
      harnesses: [{ harness: "codex", path: "/b", restored: true, error: null }],
    });
    expect(clean).toEqual({
      tone: "ok",
      message: "Restored harness configs from backup (restored Codex).",
    });
    const none = mcpRestoreSummary({
      harnesses: [{ harness: "claude", path: "/a", restored: false, error: "no backup" }],
    });
    expect(none.tone).toBe("error");
    expect(none.message).toContain("No harness config was restored");
  });
});

describe("composer $ skill picker", () => {
  test("filters by name, hides unusable skills, and sorts the active harness first", () => {
    const skills: LocalImportReport["skills"] = [
      {
        name: "review",
        source: "claude",
        path: "/claude/review/SKILL.md",
        description: "Reviews code with the other harness",
        user_invocable: true,
      },
      {
        name: "review-codex",
        source: "codex",
        path: "/codex/review-codex/SKILL.md",
        description: null,
        user_invocable: true,
      },
      {
        name: "shared",
        source: "agents",
        path: "/agents/shared/SKILL.md",
        description: null,
      },
      {
        name: "agent-only",
        source: "claude",
        path: "/claude/agent-only/SKILL.md",
        description: null,
        user_invocable: false,
      },
      {
        name: "memories",
        source: "codex",
        path: "/codex/memories/SKILL.md",
        description: null,
      },
      {
        name: "bad name",
        source: "codex",
        path: "/codex/bad/SKILL.md",
        description: null,
      },
    ];
    expect(filterMentionSkills(skills, "", "codex").map((skill) => skill.name)).toEqual([
      "review-codex",
      "shared",
      "review",
    ]);
    expect(filterMentionSkills(skills, "rev", "codex").map((skill) => skill.name)).toEqual([
      "review-codex",
      "review",
    ]);
    expect(filterMentionSkills(skills, "shared", "claude")).toHaveLength(1);
    expect(filterMentionSkills(skills, "other harness", "codex")).toEqual([]);
    expect(filterMentionSkills(skills, "agent")).toEqual([]);
    expect(filterMentionSkills(skills, "mem")).toEqual([]);
    expect(filterMentionSkills(skills, "bad")).toEqual([]);
  });

  test("validates insertable skill names and labels sources", () => {
    for (const name of ["codex-fixture", "a_b:c-2"]) {
      expect(isInsertableSkillName(name)).toBe(true);
    }
    for (const name of ["", "-x", "_x", "1", "memories", "Memories", "bad name", "a.b"]) {
      expect(isInsertableSkillName(name)).toBe(false);
    }
    expect(skillSourceLabel("claude")).toBe("Claude");
    expect(skillSourceLabel("codex")).toBe("Codex");
    expect(skillSourceLabel("opencode")).toBe("OpenCode");
    expect(skillSourceLabel("agents")).toBe("Shared");
    expect(skillSourceLabel("kiro")).toBe("Kiro");
    expect(skillSourceLabel("")).toBe("");
  });
});
