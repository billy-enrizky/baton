import type {
  LocalImportReport,
  McpRestoreResult,
  McpSyncResult,
  SkillPublishResult,
  SkillTarget,
} from "./catalog";

export function filterLocalSkills(
  skills: LocalImportReport["skills"],
  query: string,
) {
  const needle = query.trim().toLowerCase();
  if (!needle) return skills;
  return skills.filter((skill) =>
    [skill.name, skill.source, skill.path, skill.description ?? ""].some((value) =>
      value.toLowerCase().includes(needle),
    ),
  );
}

export function filterMcpServers(servers: string[], query: string) {
  const needle = query.trim().toLowerCase();
  if (!needle) return servers;
  return servers.filter((name) => name.toLowerCase().includes(needle));
}

export function filterHarnessConfigs(
  settings: LocalImportReport["settings"],
  query: string,
) {
  const needle = query.trim().toLowerCase();
  if (!needle) return settings;
  return settings.filter((entry) =>
    [
      entry.provider,
      entry.model ?? "",
      entry.auth_mode ?? "",
      entry.permission_mode ?? "",
    ].some((value) => value.toLowerCase().includes(needle)),
  );
}

export function localStateCounts(report: LocalImportReport | null) {
  return {
    skills: report?.skills_found ?? 0,
    mcpServers: report?.mcp_servers_found ?? 0,
    adopted: report?.mcp_adopted.length ?? 0,
    skipped: report?.mcp_skipped.length ?? 0,
    configuredHarnesses: report
      ? report.settings.filter((entry) => entry.configured).length
      : 0,
    harnesses: report?.settings.length ?? 0,
    diagnostics: report?.diagnostics.length ?? 0,
  };
}

export function mcpAdoptionSource(name: string, adopted: string[]) {
  const prefix = `${name} (`;
  const match = adopted.find((entry) => entry.startsWith(prefix));
  if (!match) return null;
  return match.slice(prefix.length, -1);
}

export const mcpSyncHarnessChoices = [
  { id: "claude", label: "Claude Code" },
  { id: "codex", label: "Codex" },
  { id: "opencode", label: "OpenCode" },
] as const;

export type McpSyncHarnessId = (typeof mcpSyncHarnessChoices)[number]["id"];

export function defaultMcpSyncHarnesses(): McpSyncHarnessId[] {
  return mcpSyncHarnessChoices.map((choice) => choice.id);
}

export function mcpSyncHarnessLabel(id: string) {
  return mcpSyncHarnessChoices.find((choice) => choice.id === id)?.label ?? id;
}

export function mcpSyncSummary(result: McpSyncResult): {
  tone: "ok" | "error";
  message: string;
} {
  const changed = result.harnesses
    .filter((entry) => entry.changed)
    .map((entry) => mcpSyncHarnessLabel(entry.harness));
  const unchanged = result.harnesses
    .filter((entry) => !entry.changed && !entry.error)
    .map((entry) => mcpSyncHarnessLabel(entry.harness));
  const failed = result.harnesses.filter((entry) => entry.error);
  const backups = result.harnesses.filter((entry) => entry.backup).length;
  const serverCount = result.servers.length;
  const base = `Synced ${serverCount} ${serverCount === 1 ? "server" : "servers"}`;
  const details: string[] = [];
  if (changed.length > 0) details.push(`updated ${changed.join(", ")}`);
  if (unchanged.length > 0) details.push(`already in sync: ${unchanged.join(", ")}`);
  if (failed.length > 0) {
    details.push(
      `failed: ${failed
        .map((entry) => `${mcpSyncHarnessLabel(entry.harness)} (${entry.error})`)
        .join(", ")}`,
    );
  }
  let message = details.length > 0 ? `${base} (${details.join("; ")})` : base;
  if (backups > 0) {
    message += `. ${backups} ${backups === 1 ? "backup" : "backups"} kept beside changed configs.`;
  }
  if (result.skipped.length > 0) {
    message += ` ${result.skipped.length} ${result.skipped.length === 1 ? "server" : "servers"} skipped.`;
  }
  return { tone: failed.length > 0 ? "error" : "ok", message };
}

export function mcpRestoreSummary(result: McpRestoreResult): {
  tone: "ok" | "error";
  message: string;
} {
  const restored = result.harnesses
    .filter((entry) => entry.restored)
    .map((entry) => mcpSyncHarnessLabel(entry.harness));
  const failed = result.harnesses.filter((entry) => entry.error);
  const details: string[] = [];
  if (restored.length > 0) details.push(`restored ${restored.join(", ")}`);
  if (failed.length > 0) {
    details.push(
      `failed: ${failed
        .map((entry) => `${mcpSyncHarnessLabel(entry.harness)} (${entry.error})`)
        .join(", ")}`,
    );
  }
  const base =
    restored.length > 0
      ? "Restored harness configs from backup"
      : "No harness config was restored";
  return {
    tone: failed.length > 0 ? "error" : "ok",
    message: details.length > 0 ? `${base} (${details.join("; ")}).` : `${base}.`,
  };
}

export function defaultSkillPublishTarget(source: string, targets: SkillTarget[]) {
  if (targets.length === 0) return "";
  const preferred = source === "claude" ? "codex" : "claude";
  if (targets.some((target) => target.id === preferred)) return preferred;
  return targets.find((target) => target.id !== source)?.id ?? targets[0]!.id;
}

export function skillPublishSummary(
  result: SkillPublishResult,
  targetLabel: (id: string) => string,
) {
  const label = targetLabel(result.to);
  if (result.updated) {
    return `Updated ${result.skill} in ${label}: ${result.destination}`;
  }
  if (result.published) {
    return `Published ${result.skill} to ${label}: ${result.destination}`;
  }
  return `${result.skill} is already published in ${label}; existing copy left untouched (${result.destination})`;
}
