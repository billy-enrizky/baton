import type { LocalImportReport } from "./catalog";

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
