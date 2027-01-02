export type Harness = {
  id: string;
  name: string;
  kind: "builtin" | "configured";
  binary: string;
  installed?: boolean;
  profile?: string;
  model: string | null;
  auth: {
    mode: string;
    description: string;
    api_key_present: boolean;
    api_recipe_ready: boolean;
    vendor_login: boolean;
    api_key: boolean;
    custom_base_url: boolean;
  };
  effort: {
    supported: boolean;
    kind: string;
    values: string[];
  };
};

export type HarnessProfile = {
  name: string;
  active: boolean;
  status: "ready" | "cooling" | "signed_out";
  cooldown_until: number | null;
  mode: string;
  description: string;
  model: string;
  codex_profile: string | null;
  api_key_present: boolean;
};

export type ProviderProfiles = {
  id: string;
  name: string;
  active: string;
  profiles: HarnessProfile[];
};

export type ProfileCatalog = {
  providers: ProviderProfiles[];
};

export type ModelCatalog = {
  provider: string;
  profile?: string;
  current: string;
  models: string[];
  model_efforts?: Record<string, string[]>;
};

export type EffortCatalog = {
  provider: string;
  effort: {
    supported: boolean;
    kind: string;
    values: string[];
  };
};

export type Thread = {
  id: string;
  title: string;
  cwd: string;
  project_root?: string | null;
  provider: string;
  model: string | null;
  effort: string | null;
  permission_mode?: string;
  goal?: string | null;
  goal_paused?: boolean;
  goal_status?: string;
  goal_started_at?: string | null;
  goal_paused_at?: string | null;
  goal_checks?: number;
  goal_last_check?: string | null;
};

export type ThreadSummary = {
  id: string;
  title: string;
  cwd: string;
  project_root?: string | null;
  provider: string;
  model?: string | null;
  effort?: string | null;
  permission_mode?: string;
  goal?: string | null;
  goal_paused?: boolean;
  goal_status?: string;
  goal_started_at?: string | null;
  goal_paused_at?: string | null;
  goal_checks?: number;
  goal_last_check?: string | null;
  running_turns: number;
  archived: boolean;
  updated_at?: string;
  pending_approvals?: number;
  pending_questions?: number;
};

export type Message = {
  id: number;
  turn: number;
  role: string;
  provider: string;
  model: string | null;
  text: string;
  created_at: string;
};

export type TurnRejection = {
  seq: number;
  reason: string;
  retry?: boolean;
};

export type MessagesPage = {
  thread_id: string;
  cursor: number;
  running_turns: number;
  turn_started_at?: string | null;
  rejection?: TurnRejection | null;
  messages: Message[];
  live: { text: string; reasoning?: string | null; streaming: boolean } | null;
};

export type QueueEntry = {
  id: number;
  text: string;
};

export type QueuePage = {
  thread_id: string;
  count: number;
  queue: QueueEntry[];
};

export type QueueDrainResult = {
  thread_id: string;
  drained: boolean;
  busy: boolean;
  count: number;
  queue_id?: number;
  text?: string;
};

export type ScheduleRun = {
  id: string;
  schedule_id: string;
  thread_id: string;
  trigger: string;
  status: string;
  fired_for: string | null;
  error: string | null;
  created_at: string;
};

export type ScheduleRow = {
  id: string;
  thread_id: string;
  thread_title: string | null;
  prompt: string;
  expression: string;
  next_run_at: string;
  last_run_at: string | null;
  last_run?: ScheduleRun | null;
  created_at: string;
  enabled: boolean;
  claimed_at: string | null;
};

export type SchedulesPage = {
  schedules: ScheduleRow[];
};
export type SteerResult = {
  thread_id: string;
  accepted: boolean;
  delivered: boolean;
  rejected: boolean;
  pending: boolean;
  reason: string | null;
  replayed?: boolean;
};

export type SteerStatus = {
  thread_id: string;
  pending: boolean;
  delivered: boolean;
  rejected: boolean;
  reason: string | null;
};
export type RetryableTurn = {
  turn: number;
  provider: string;
  model: string | null;
  phase: string;
  error_preview: string | null;
  prompt_preview: string;
  prompt_len: number;
};

export type SessionSummary = {
  provider: string;
  native_session_id: string;
  title: string;
  model: string | null;
  cwd: string | null;
  last_active_ms: number;
  messages: number;
};
export type GitSettings = {
  cwd: string;
  name: string;
  email: string;
  default_branch: string;
};

export type HandoffPreview = {
  thread_id: string;
  needed: boolean;
  payload?: string;
  unseen: number;
};
export type ApprovalChoice = {
  id: string;
  label: string;
  kind: string;
};

export type Approval = {
  request_id: string;
  thread_id: string;
  kind: string;
  summary: string;
  choices: ApprovalChoice[];
};

export type QuestionOption = {
  id: string;
  label: string;
  description: string;
};

export type QuestionPrompt = {
  id: string;
  header: string;
  question: string;
  options: QuestionOption[];
  allow_custom: boolean;
  multi_select: boolean;
  max_selections?: number | null;
  secret: boolean;
  single_line: boolean;
};

export type QuestionRequest = {
  request_id: string;
  thread_id: string;
  questions: QuestionPrompt[];
};
export type Subagent = {
  thread_id: string;
  thread_title: string;
  turn: number;
  provider: string;
  name: string;
  detail: string | null;
  effort: string | null;
  status: string;
  started_at: string;
  finished_at: string | null;
};

export type WorkerAutoClose = {
  kept: boolean;
  closes_at: string | null;
};

export type OrchestrationTask = {
  id: string;
  title: string;
  provider: string;
  model: string;
  status: string;
  thread_id: string | null;
  worktree_path: string | null;
  branch: string | null;
  prompt?: string | null;
  text?: string | null;
  error?: string | null;
  reasoning_effort?: string | null;
  created_at?: string | null;
  finished_at?: string | null;
  keep_open?: boolean;
  auto_close?: WorkerAutoClose | null;
};

export type WorkerKeepOpenResult = {
  task_id: string;
  kept: boolean;
  changed: boolean;
  auto_close: WorkerAutoClose;
};

export type OrchestrationRun = {
  id: string;
  goal: string;
  coordinator_provider: string;
  coordinator_model: string;
  summary: string | null;
  status: string;
  created_at: string;
  finished_at: string | null;
  tasks: OrchestrationTask[];
};

export type AuditEvent = {
  id: number;
  actor: string;
  action: string;
  scope: string;
  target: string | null;
  thread_id: string | null;
  result: string;
  created_at: string;
};
export type LatestDiff = {
  thread_id: string;
  turn: number | null;
  diff: string | null;
};

export type ReviewNote = {
  id: number;
  path: string;
  line: number;
  added: boolean;
  body: string;
  created_at?: string;
};

export type ReviewNotesPage = {
  thread_id: string;
  turn: number | null;
  diff_fingerprint: string | null;
  notes: ReviewNote[];
};

export type Checkpoint = {
  turn: number;
  git_ref: string;
  created_at: string;
};

export type CheckpointDiff = {
  thread_id: string;
  turn: number;
  git_ref: string;
  diff: string;
  truncated: boolean;
};
export type FileListing = {
  files: string[];
  truncated: boolean;
  capped: boolean;
};

export type GrepMatch = {
  path: string;
  line: number;
  text: string;
};

export type GrepListing = {
  matches: GrepMatch[];
  truncated: boolean;
};

export type FilePreview = {
  path: string;
  kind?: "text" | "image" | "pdf";
  text?: string;
  truncated: boolean;
  mime_type?: string;
  data_url?: string;
  width?: number;
  height?: number;
  bytes?: number;
  sha256?: string | null;
  editable?: boolean;
};

export type FileMutationResult = {
  path: string;
  sha256: string;
  bytes: number;
};
export type UsageRow = {
  turn: number;
  provider: string;
  model: string | null;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_creation_tokens: number;
  cost_usd: number | null;
  created_at: string;
};

export type UsageReport = {
  thread_id: string;
  totals: {
    input_tokens: number;
    output_tokens: number;
    cache_read_tokens: number;
    cache_creation_tokens: number;
    cost_usd: number;
  };
  rows: UsageRow[];
};
export type Worktree = {
  path: string;
  head?: string;
  branch?: string;
  bare?: boolean;
  detached?: boolean;
};

export type WorktreeCreateResult = {
  path: string;
  branch: string;
};

export type InterruptResult = {
  thread_id: string;
  accepted: boolean;
  replayed?: boolean;
};

import { isTransportError, type TransportHealthEvent } from "./hostHealth";

let nextId = 1;
const transportListeners = new Set<(event: TransportHealthEvent) => void>();

export function subscribeTransportHealth(
  listener: (event: TransportHealthEvent) => void,
) {
  transportListeners.add(listener);
  return () => {
    transportListeners.delete(listener);
  };
}

function emitTransportHealth(event: TransportHealthEvent) {
  for (const listener of transportListeners) {
    listener(event);
  }
}

export async function request<T>(
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> {
  const id = nextId++;
  let reply: {
    ok?: boolean;
    error?: string;
    response?: { ok?: boolean; result?: unknown; error?: { message?: string; hint?: string } };
  };
  try {
    reply = await chrome.runtime.sendMessage({
      type: "baton-request",
      request: { v: 1, kind: "request", id, command, args },
    });
  } catch (caught) {
    const detail = String(caught);
    emitTransportHealth({ ok: false, detail });
    throw new Error(detail);
  }
  if (!reply?.ok) {
    const detail = reply?.error ?? "bridge error";
    if (isTransportError(detail)) {
      emitTransportHealth({ ok: false, detail });
    }
    throw new Error(detail);
  }
  emitTransportHealth({ ok: true });
  if (!reply.response?.ok) {
    const message = reply.response?.error?.message ?? "host error";
    const hint = reply.response?.error?.hint;
    const error = new Error(message) as Error & { hint?: string };
    if (typeof hint === "string" && hint.trim() !== "") error.hint = hint;
    throw error;
  }
  return reply.response.result as T;
}

export type LocalImportReport = {
  sessions_found: number;
  sessions_imported: number;
  sessions_already_present: number;
  sessions_failed: { provider: string; session: string; error: string }[];
  threads: { id: string; provider: string; title: string }[];
  mcp_servers_found: number;
  mcp_servers: string[];
  mcp_adopted: string[];
  mcp_skipped: string[];
  mcp_error: string | null;
  skills_found: number;
  skills: {
    name: string;
    source: string;
    path: string;
    description: string | null;
    user_invocable?: boolean;
  }[];
  settings: {
    provider: string;
    supported: boolean;
    configured: boolean;
    model: string | null;
    auth_mode: string | null;
    permission_mode: string | null;
    api_key_present: boolean;
  }[];
  diagnostics: { source: string; path: string; error: string }[];
};

export type OpenBrowserStatus = {
  cli: { installed: boolean; path: string | null; version: string | null };
  installers: {
    uv: boolean;
    pipx: boolean;
    pip: boolean;
    python: string | null;
    npx: boolean;
  };
  mcp: { target: string; configured: boolean }[];
  skills_installed: boolean;
  star_url: string;
};

export type OpenBrowserInstallResult = {
  kind: string;
  ok?: boolean;
  output?: string;
  verified?: boolean;
  target?: string;
  path?: string | null;
  already_configured?: boolean;
  status: OpenBrowserStatus;
};

export type OpenBrowserEnsureResult = {
  ok: boolean;
  cli: { action: string; ok: boolean; installed: boolean; output: string | null };
  mcp: {
    target: string;
    action: string;
    ok: boolean;
    path?: string | null;
    message?: string;
  }[];
  status: OpenBrowserStatus;
};

export type ProjectChoice = {
  path: string;
  name: string;
  exists: boolean;
  will_create: boolean;
  is_git: boolean;
};

export type ProjectListRow = {
  root: string;
  name: string;
  threads: number;
  last_active: string;
  latest_thread: string | null;
  latest_title: string | null;
  trusted: boolean;
};

export type ProjectCreateResult = {
  path: string;
  name: string;
  created: boolean;
  registered: boolean;
};

export type FolderPickStart = { pick_id: string };

export type FolderPickStatus =
  | { state: "pending" }
  | { state: "done"; path: string }
  | { state: "cancelled" }
  | { state: "error"; message?: string };

export type McpSyncHarnessResult = {
  harness: string;
  path: string;
  servers: string[];
  changed: boolean;
  backup: string | null;
  error: string | null;
};

export type McpSyncResult = {
  servers: string[];
  harnesses: McpSyncHarnessResult[];
  skipped: { name: string; reason: string; keep_existing: boolean }[];
};

export type McpRestoreHarnessResult = {
  harness: string;
  path: string;
  restored: boolean;
  error: string | null;
};

export type McpRestoreResult = {
  harnesses: McpRestoreHarnessResult[];
};

export type SkillTarget = {
  id: string;
  root: string;
};

export type SkillTargetsPage = {
  targets: SkillTarget[];
};

export type SkillPublishResult = {
  skill: string;
  from: string;
  to: string;
  destination: string;
  published: boolean;
  already_published: boolean;
  updated?: boolean;
};

export type QueueEditResult = {
  thread_id: string;
  queue_id: number;
  text: string;
  edited: boolean;
  replayed?: boolean;
};

export type GitCheckRow = {
  name: string;
  state: string;
  bucket: string;
  description: string | null;
  link: string | null;
};

export type GitChecksReport = {
  cwd: string;
  forge: "github" | "gitlab" | null;
  pr: {
    number: number;
    title: string;
    url: string;
    state: string;
    mergeable: string | null;
    head_ref: string;
    draft: boolean;
  } | null;
  checks: GitCheckRow[];
  error: string | null;
};

export type GitCommitResult = {
  sha: string;
  files: number;
  message: string;
  branch: string;
};

export type GitPushTarget = {
  remote: string;
  local_branch: string;
  remote_branch: string;
  upstream: boolean;
  ahead: number;
  behind: number;
};

export type GhAuthStatus = {
  installed: boolean;
  authenticated: boolean;
  host: string | null;
  account: string | null;
  detail: string;
};

export type GitWorkflowStatus = {
  cwd: string;
  is_repo: boolean;
  branch: string | null;
  forge: "github" | "gitlab" | null;
  staged_count: number;
  unstaged_count: number;
  untracked_count: number;
  conflicts: boolean;
  operation: string | null;
  push_targets: GitPushTarget[];
  gh_auth: GhAuthStatus;
  error: string | null;
};

export type GitBranchEntry = {
  name: string;
  current: boolean;
  upstream: string | null;
  committed_at: number | null;
};

export type GitRemoteBranchEntry = {
  name: string;
  local_name: string;
  committed_at: number | null;
};

export type GitBranchList = {
  cwd: string;
  is_repo: boolean;
  current: string | null;
  detached: boolean;
  branches: GitBranchEntry[];
  remotes: GitRemoteBranchEntry[];
  changed_files: number;
  operation: string | null;
  conflicts: boolean;
  status_error: string | null;
  error: string | null;
};

export type GitSwitchResult = {
  cwd: string;
  branch: string;
  previous: string | null;
  created: boolean;
  tracking: string | null;
};

export type GitPushResult = {
  remote: string;
  branch: string;
  remote_branch: string;
  upstream: boolean;
  head: string;
};

export type GitPrCreateResult = {
  url: string;
  number: number | null;
  title: string;
  branch: string;
  base: string;
  forge: "github" | "gitlab";
};

export type GitPrReviewAction = "approve" | "comment" | "request-changes";

export type GitPrReviewResult = {
  number: number;
  url: string;
  title: string;
  action: GitPrReviewAction;
  forge: "github" | "gitlab";
};

export type GitPrMergeMethod = "squash" | "merge" | "rebase";

export type GitPrMergeResult = {
  number: number;
  url: string;
  title: string;
  method: GitPrMergeMethod;
  forge: "github" | "gitlab";
};
