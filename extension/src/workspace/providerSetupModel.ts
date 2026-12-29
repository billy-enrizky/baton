/// Pure model for the guided "Connect AI" setup sheet: what counts as a
/// ready harness, which methods exist, which providers each accepts, and the
/// exact auth-test / auth-save argument shapes built from form state.

import type { Harness, ProfileCatalog } from "./catalog";

export type AuthOptionSource = {
  id: string;
  label: string;
  providers: string[];
  fields: string[];
  default_endpoints: Record<string, string>;
};

export type AuthOptions = {
  sources: AuthOptionSource[];
  aws_profiles: string[];
  aws_default_region: string | null;
  gcp_project: string | null;
  gcp_adc_present: boolean;
  keychain_available: boolean;
  env_file_path: string;
};

export type AuthProbeResult = {
  ok: boolean;
  status_code: number | null;
  message: string;
  hint: string;
  models: string[];
};

export type AuthSaveResult = {
  provider: string;
  profile: string;
  mode: string;
  source: string;
  storage: string;
  activated: boolean;
  description: string;
};

export type OnboardingJobState =
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "timed_out";

export type OnboardingJob = {
  job_id: string;
  kind: "login" | "install";
  provider: string;
  profile: string | null;
  state: OnboardingJobState;
  oauth_url: string | null;
  device_code: string | null;
  message: string | null;
  hint: string | null;
  exit_code: number | null;
  lines: string[];
  steps: string[];
  step_index: number;
  installed: boolean | null;
  path: string | null;
  version: string | null;
  started_at: number;
  finished_at: number | null;
  reused?: boolean;
};

export type HarnessInstallPrerequisite = {
  name: string;
  present: boolean;
  required: boolean;
};

export type HarnessInstallPlan = {
  provider: string;
  name: string;
  package_name: string;
  description: string;
  os: string;
  arch: string;
  supported: boolean;
  unsupported_reason: string | null;
  installed: boolean;
  path: string | null;
  version: string | null;
  binary: string;
  install_dir: string;
  source_url: string;
  prerequisites: HarnessInstallPrerequisite[];
  missing_prerequisites: string[];
  steps: string[];
};

export type SetupMethodId =
  | "subscription"
  | "api-key"
  | "bedrock"
  | "vertex"
  | "azure"
  | "gateway"
  | "vercel";

export type SetupMethod = {
  id: SetupMethodId;
  label: string;
  providers: string[];
  hint: string;
};

export const SETUP_METHODS: readonly SetupMethod[] = [
  {
    id: "subscription",
    label: "Subscription sign-in",
    providers: ["claude", "codex", "cursor", "grok", "opencode", "antigravity"],
    hint: "Use the plan you already pay for.",
  },
  {
    id: "api-key",
    label: "API key",
    providers: ["claude", "codex", "antigravity", "grok", "opencode"],
    hint: "Paste a key from the provider.",
  },
  {
    id: "bedrock",
    label: "Amazon Bedrock",
    providers: ["claude"],
    hint: "Use an AWS region and profile.",
  },
  {
    id: "vertex",
    label: "Google Vertex AI",
    providers: ["claude", "antigravity"],
    hint: "Use a Google Cloud project.",
  },
  {
    id: "azure",
    label: "Azure OpenAI",
    providers: ["codex"],
    hint: "Use an Azure OpenAI endpoint.",
  },
  {
    id: "gateway",
    label: "LiteLLM or custom gateway",
    providers: ["claude", "codex", "grok", "antigravity", "opencode", "cursor"],
    hint: "Point at any OpenAI-compatible gateway.",
  },
  {
    id: "vercel",
    label: "Vercel AI Gateway",
    providers: ["claude", "codex"],
    hint: "Use the hosted AI Gateway.",
  },
];

const PROVIDER_LABELS: Record<string, string> = {
  claude: "Claude Code",
  codex: "Codex",
  cursor: "Cursor",
  grok: "Grok",
  opencode: "OpenCode",
  antigravity: "Antigravity",
};

export function providerLabel(id: string): string {
  return PROVIDER_LABELS[id] ?? id;
}

export function setupMethod(id: SetupMethodId | null): SetupMethod | null {
  return SETUP_METHODS.find((method) => method.id === id) ?? null;
}

/// A harness can run a turn when the host reports a ready API recipe with a
/// present key, or a subscription/agent harness whose active profile is not
/// signed out.
export function harnessReady(
  harness: Harness,
  profiles: ProfileCatalog | null | undefined,
): boolean {
  if (harness.installed === false) return false;
  if (harness.kind === "configured") return true;
  const providerProfiles = profiles?.providers.find((entry) => entry.id === harness.id);
  const active = providerProfiles?.profiles.find((entry) => entry.active);
  if (active?.status === "signed_out") return false;
  if (harness.auth.mode === "api") {
    return harness.auth.api_key_present && harness.auth.api_recipe_ready;
  }
  return true;
}

export function readyHarness(
  harnesses: Harness[],
  profiles: ProfileCatalog | null | undefined,
): Harness | null {
  return harnesses.find((harness) => harnessReady(harness, profiles)) ?? null;
}

/// A stored thread keeps its provider; a first run prefers a ready harness so
/// the composer opens on a harness that can actually send.
export function pickInitialHarness(
  harnesses: Harness[],
  profiles: ProfileCatalog | null | undefined,
  storedProvider?: string | null,
): Harness | undefined {
  const stored = storedProvider
    ? harnesses.find((entry) => entry.id === storedProvider)
    : undefined;
  return stored ?? readyHarness(harnesses, profiles) ?? harnesses[0];
}

export function defaultEndpoint(
  options: AuthOptions | null,
  sourceId: string,
  provider: string,
): string {
  const source = options?.sources.find((entry) => entry.id === sourceId);
  return source?.default_endpoints?.[provider] ?? "";
}

export function jobTerminal(job: OnboardingJob | null | undefined): boolean {
  return Boolean(job && job.state !== "running");
}

export type SetupDraftState = {
  provider: string;
  profile: string;
  key: string;
  endpoint: string;
  region: string;
  awsProfile: string;
  projectId: string;
  credentialsFile: string;
  model: string;
};

export const EMPTY_SETUP_DRAFT: SetupDraftState = {
  provider: "claude",
  profile: "",
  key: "",
  endpoint: "",
  region: "",
  awsProfile: "",
  projectId: "",
  credentialsFile: "",
  model: "",
};

/// The exact argument object for auth-test and gateway-models-fetch. Empty
/// form fields are omitted so the host applies its own defaults.
export function buildSetupDraft(
  method: SetupMethodId,
  state: SetupDraftState,
): Record<string, unknown> {
  const draft: Record<string, unknown> = { provider: state.provider };
  const key = state.key.trim();
  const endpoint = state.endpoint.trim();
  const region = state.region.trim();
  const model = state.model.trim();
  switch (method) {
    case "api-key":
      draft.source = "direct";
      if (key) draft.key = key;
      break;
    case "bedrock":
      draft.source = "bedrock";
      if (region) draft.region = region;
      if (state.awsProfile.trim()) draft.aws_profile = state.awsProfile.trim();
      break;
    case "vertex":
      draft.source = "vertex";
      if (state.projectId.trim()) draft.project_id = state.projectId.trim();
      if (region) draft.region = region;
      if (state.credentialsFile.trim()) {
        draft.credentials_file = state.credentialsFile.trim();
      }
      break;
    case "azure":
      draft.source = "azure";
      if (endpoint) draft.endpoint = endpoint;
      if (key) draft.key = key;
      if (model) draft.model = model;
      break;
    case "gateway":
      draft.source = "third-party";
      if (endpoint) draft.endpoint = endpoint;
      if (key) draft.key = key;
      if (model) draft.model = model;
      break;
    case "vercel":
      draft.source = "vercel";
      if (endpoint) draft.endpoint = endpoint;
      if (key) draft.key = key;
      break;
    case "subscription":
      break;
  }
  return draft;
}

/// auth-save args add the optional profile, the model default, and whether
/// the new connection should become the active profile.
export function buildSaveArgs(
  method: SetupMethodId,
  state: SetupDraftState,
  activate = true,
): Record<string, unknown> {
  const args = buildSetupDraft(method, state);
  const profile = state.profile.trim();
  if (profile && profile !== "default") args.profile = profile;
  const model = state.model.trim();
  if (model) args.model = model;
  args.activate = activate;
  return args;
}

/// The host returns the plan fields the sheet relies on; a partial object from
/// an older host must not be mistaken for a missing harness.
export function isInstallPlan(value: unknown): value is HarnessInstallPlan {
  if (!value || typeof value !== "object") return false;
  const plan = value as Partial<HarnessInstallPlan>;
  return (
    typeof plan.provider === "string" &&
    typeof plan.name === "string" &&
    typeof plan.installed === "boolean" &&
    typeof plan.supported === "boolean" &&
    Array.isArray(plan.prerequisites) &&
    Array.isArray(plan.missing_prerequisites)
  );
}

/// Plain-English description of a failed install prerequisite, never a shell
/// command or an environment variable name.
export function prerequisiteNotice(plan: HarnessInstallPlan): string | null {
  if (!plan.supported) return plan.unsupported_reason ?? "This computer is not supported.";
  if (plan.missing_prerequisites.length === 0) return null;
  return `Install ${plan.missing_prerequisites.join(", ")} first, then try again.`;
}

export const AWS_REGIONS = [
  "us-east-1",
  "us-east-2",
  "us-west-2",
  "eu-west-1",
  "eu-central-1",
  "ap-southeast-1",
  "ap-northeast-1",
] as const;

export const VERTEX_REGIONS = [
  "us-central1",
  "us-east5",
  "europe-west1",
  "asia-southeast1",
] as const;
