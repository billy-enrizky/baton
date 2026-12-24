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
