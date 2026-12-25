import type { ScheduleRow, ScheduleRun, ThreadSummary } from "./catalog";

export type ScheduleForm = {
  thread: string;
  cron: string;
  prompt: string;
};

export function filterSchedules(schedules: ScheduleRow[], query: string) {
  const needle = query.trim().toLowerCase();
  if (!needle) return schedules;
  return schedules.filter((schedule) =>
    [
      schedule.prompt,
      schedule.expression,
      schedule.thread_title ?? "",
      schedule.thread_id,
      schedule.enabled ? "active enabled" : "paused disabled",
    ].some((value) => value.toLowerCase().includes(needle)),
  );
}

export function scheduleCounts(schedules: ScheduleRow[]) {
  const active = schedules.filter((schedule) => schedule.enabled).length;
  return { total: schedules.length, active, paused: schedules.length - active };
}

export function validateScheduleForm(form: ScheduleForm) {
  if (!form.thread.trim()) return "Choose a thread to receive the prompt.";
  if (!form.cron.trim()) return "Enter a cron expression.";
  if (form.cron.trim().split(/\s+/).length !== 5) {
    return "Use five cron fields: minute hour day month weekday.";
  }
  if (!form.prompt.trim()) return "Enter a prompt for each run.";
  return null;
}

export function scheduleThreadLabel(
  schedule: ScheduleRow,
  threads: ThreadSummary[],
) {
  if (schedule.thread_title?.trim()) return schedule.thread_title.trim();
  const thread = threads.find((entry) => entry.id === schedule.thread_id);
  return thread?.title ?? schedule.thread_id.slice(0, 8);
}

/// Looks up the schedule a run belongs to so the Runs view can name the
/// prompt and cron even when that schedule was later removed.
export function scheduleRunSource(run: ScheduleRun, schedules: ScheduleRow[]) {
  const schedule = schedules.find((entry) => entry.id === run.schedule_id);
  return {
    exists: Boolean(schedule),
    prompt: schedule?.prompt ?? "",
    expression: schedule?.expression ?? "",
    threadTitle: schedule?.thread_title ?? "",
  };
}

export function formatScheduleTimestamp(value: string | null) {
  if (!value) return "Never";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

export type AutomationTemplate = {
  id: string;
  category: string;
  label: string;
  description: string;
  cron: string;
  prompt: string;
};

/// The four starters Orca lists under "Start from a template", with the same
/// labels, descriptions, and prompts at the pinned source. Orca builds the
/// schedule from presets (weekdays 09:00, weekly 14:00 on day 4, daily 16:30,
/// hourly at :15); Baton stores the five-field cron expression directly.
export const AUTOMATION_TEMPLATES: AutomationTemplate[] = [
  {
    id: "repo-health-weekday",
    category: "Repo health",
    label: "Weekday repo audit",
    description:
      "Check dependencies, failing tests, and risky open changes each weekday.",
    cron: "0 9 * * 1-5",
    prompt:
      "Review the repository health. Check dependency updates, failing tests, lint/typecheck status, and risky open changes. Summarize findings and suggest the next action.",
  },
  {
    id: "release-prep-weekly",
    category: "Release prep",
    label: "Release readiness",
    description:
      "Prepare a weekly release risk summary from the current project state.",
    cron: "0 14 * * 4",
    prompt:
      "Prepare a release readiness summary. Look for blockers, unmerged risky changes, missing validation, and documentation gaps. End with a concise release/no-release recommendation.",
  },
  {
    id: "recurring-review-daily",
    category: "Recurring review",
    label: "Daily change review",
    description:
      "Scan recent work and call out correctness, UX, and test coverage risks.",
    cron: "30 16 * * *",
    prompt:
      "Review recent changes in this workspace. Focus on correctness risks, UX regressions, missing tests, and follow-up tasks. Keep the report short and actionable.",
  },
  {
    id: "maintenance-hourly",
    category: "Maintenance",
    label: "Hourly queue check",
    description:
      "Look for stuck work, stale generated files, and failed local validation.",
    cron: "15 * * * *",
    prompt:
      "Check for stuck work, stale generated files, failing validation, and anything that needs human attention. Report only actionable issues.",
  },
];

export function applyAutomationTemplate(
  template: AutomationTemplate,
  thread: string,
): ScheduleForm {
  return { thread, cron: template.cron, prompt: template.prompt };
}

export function blankAutomationForm(thread: string): ScheduleForm {
  return { thread, cron: "", prompt: "" };
}
