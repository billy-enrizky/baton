import { useEffect, useRef, useState } from "react";
import {
  CheckIcon,
  ChevronRightIcon,
  Cross2Icon,
  ExclamationTriangleIcon,
  ExternalLinkIcon,
} from "@radix-ui/react-icons";
import type { Harness, ProfileCatalog } from "./catalog";
import { request } from "./catalog";
import { transportDetailMessage } from "./hostHealth";
import { BrandLogo } from "./BrandLogo";
import { BusyLabel, LoadingLine, Spinner } from "./Spinner";
import {
  AWS_REGIONS,
  EMPTY_SETUP_DRAFT,
  SETUP_METHODS,
  VERTEX_REGIONS,
  buildSaveArgs,
  buildSetupDraft,
  defaultEndpoint,
  isInstallPlan,
  prerequisiteNotice,
  providerLabel,
  readyHarness,
  setupMethod,
  type AuthOptions,
  type AuthProbeResult,
  type AuthSaveResult,
  type HarnessInstallPlan,
  type OnboardingJob,
  type SetupDraftState,
  type SetupMethodId,
} from "./providerSetupModel";

export type ProviderSetupProps = {
  harnesses: Harness[];
  profiles: ProfileCatalog | null;
  projectName?: string;
  initialOpen?: boolean;
  onConnected: (provider: string) => Promise<void> | void;
  onStartChatting?: () => void;
  onDemo?: () => void;
  onTour?: () => void;
  onDismiss?: () => void;
};

type Feedback = { tone: "ok" | "error"; message: string; hint?: string };

function errorMessage(caught: unknown): string {
  return caught instanceof Error ? caught.message : String(caught);
}

function Field({
  label,
  children,
}: {
  label: string;
  children: React.ReactNode;
}) {
  return (
    <label className="provider-setup__field">
      <span>{label}</span>
      {children}
    </label>
  );
}

/// Layout-matched placeholder while the harness catalog loads. It mirrors the
/// Connect AI heading and method rows so the landing does not flash empty or
/// jump when the real sheet arrives.
export function ProviderSetupSkeleton() {
  return (
    <div
      className="provider-setup provider-setup--skeleton"
      data-provider-setup="loading"
      role="status"
      aria-label="Loading providers"
      aria-busy="true"
    >
      <div className="provider-setup__head" aria-hidden="true">
        <span className="provider-setup__skeleton-heading">
          <Spinner />
          <span className="provider-setup__skeleton provider-setup__skeleton--heading" />
        </span>
      </div>
      <div className="provider-setup__methods" aria-hidden="true">
        {SETUP_METHODS.map((entry) => (
          <div key={entry.id} className="provider-setup__skeleton-method">
            <span className="provider-setup__skeleton provider-setup__skeleton--logos" />
            <span className="provider-setup__skeleton provider-setup__skeleton--label" />
            <span className="provider-setup__skeleton provider-setup__skeleton--chevron" />
          </div>
        ))}
      </div>
    </div>
  );
}

/// The guided "Connect AI" sheet. It is shared by onboarding step 2, Settings
/// accounts, and the composer auth banner, renders inline (never a nested
/// modal), and only ever names built-in harnesses and allowlisted host RPCs.
export function ProviderSetup({
  harnesses,
  profiles,
  projectName,
  initialOpen = false,
  onConnected,
  onStartChatting,
  onDemo,
  onTour,
  onDismiss,
}: ProviderSetupProps) {
  const [options, setOptions] = useState<AuthOptions | null>(null);
  const [optionsError, setOptionsError] = useState<string | null>(null);
  const [open, setOpen] = useState(initialOpen);
  const [method, setMethod] = useState<SetupMethodId | null>(null);
  const [draft, setDraft] = useState<SetupDraftState>(EMPTY_SETUP_DRAFT);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  const [storage, setStorage] = useState<string | null>(null);
  const [models, setModels] = useState<string[]>([]);
  const [job, setJob] = useState<OnboardingJob | null>(null);
  const [savedForInstall, setSavedForInstall] = useState<string | null>(null);
  const [plan, setPlan] = useState<HarnessInstallPlan | null>(null);
  const [planLoading, setPlanLoading] = useState(false);
  const [cancelBusy, setCancelBusy] = useState(false);
  const [customRegion, setCustomRegion] = useState(false);
  const [customAwsProfile, setCustomAwsProfile] = useState(false);
  const mounted = useRef(true);
  const pollToken = useRef(0);
  const planToken = useRef(0);

  const ready = readyHarness(harnesses, profiles);
  const busy = busyAction !== null;

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      pollToken.current += 1;
    };
  }, []);

  useEffect(() => {
    let alive = true;
    void request<AuthOptions>("auth-options", {})
      .then((next) => {
        if (alive) setOptions(next);
      })
      .catch((caught) => {
        if (alive) setOptionsError(errorMessage(caught));
      });
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    if (!options) return;
    setDraft((current) => ({
      ...current,
      region: current.region || options.aws_default_region || AWS_REGIONS[0],
      projectId: current.projectId || options.gcp_project || "",
    }));
  }, [options]);

  function patchDraft(patch: Partial<SetupDraftState>) {
    setDraft((current) => ({ ...current, ...patch }));
  }

  async function refreshPlan(provider: string): Promise<HarnessInstallPlan | null> {
    const token = ++planToken.current;
    setPlanLoading(true);
    try {
      const next = await request<HarnessInstallPlan>("harness-install-plan", { provider });
      const valid = isInstallPlan(next) ? next : null;
      if (mounted.current && token === planToken.current) setPlan(valid);
      return valid;
    } catch {
      // The sign-in button still works when the install plan cannot be read.
      if (mounted.current && token === planToken.current) setPlan(null);
      return null;
    } finally {
      if (mounted.current && token === planToken.current) setPlanLoading(false);
    }
  }

  function backToMethods() {
    pollToken.current += 1;
    planToken.current += 1;
    setPlanLoading(false);
    setMethod(null);
    setFeedback(null);
    setStorage(null);
    setModels([]);
    setJob(null);
    setPlan(null);
    setSavedForInstall(null);
  }

  function chooseMethod(next: SetupMethodId) {
    const info = setupMethod(next);
    const provider = info?.providers[0] ?? "claude";
    pollToken.current += 1;
    setMethod(next);
    setFeedback(null);
    setStorage(null);
    setModels([]);
    setJob(null);
    setPlan(null);
    setSavedForInstall(null);
    setCustomRegion(false);
    setCustomAwsProfile(false);
    setDraft((current) => ({
      ...EMPTY_SETUP_DRAFT,
      provider,
      region: current.region || options?.aws_default_region || AWS_REGIONS[0],
      projectId: options?.gcp_project ?? "",
      endpoint: next === "vercel" ? defaultEndpoint(options, "vercel", provider) : "",
    }));
    void refreshPlan(provider);
  }

  function selectProvider(next: string) {
    pollToken.current += 1;
    setFeedback(null);
    setJob(null);
    setModels([]);
    setPlan(null);
    setSavedForInstall(null);
    setDraft((current) => ({
      ...current,
      provider: next,
      endpoint:
        method === "vercel" ? defaultEndpoint(options, "vercel", next) : current.endpoint,
    }));
    void refreshPlan(next);
  }

  async function pollJob(
    command: "auth-login-status" | "harness-install-status",
    jobId: string,
    provider: string,
    finishAfterInstall = false,
  ) {
    const token = ++pollToken.current;
    const deadline = Date.now() + 10 * 60 * 1000;
    for (;;) {
      await new Promise((resolve) => setTimeout(resolve, 700));
      if (!mounted.current || token !== pollToken.current) return;
      if (Date.now() > deadline) {
        setBusyAction(null);
        setFeedback({ tone: "error", message: "That took too long. Try again." });
        return;
      }
      let snapshot: OnboardingJob;
      try {
        snapshot = await request<OnboardingJob>(command, { job_id: jobId });
      } catch (caught) {
        if (!mounted.current || token !== pollToken.current) return;
        setBusyAction(null);
        setFeedback({ tone: "error", message: errorMessage(caught) });
        return;
      }
      if (!mounted.current || token !== pollToken.current) return;
      setJob(snapshot);
      if (snapshot.state === "running") continue;
      setBusyAction(null);
      const installing = snapshot.kind === "install";
      if (snapshot.state === "succeeded") {
        if (snapshot.kind === "login") {
          setFeedback({ tone: "ok", message: "Signed in." });
          await onConnected(provider);
          if (mounted.current && onStartChatting) {
            setOpen(false);
            setMethod(null);
          }
        } else {
          await refreshPlan(provider);
          if (!mounted.current) return;
          setFeedback({
            tone: "ok",
            message: method === "subscription" ? "Installed. Sign in next." : "Installed.",
          });
          if (finishAfterInstall) {
            setSavedForInstall(null);
            await onConnected(provider);
            if (mounted.current && onStartChatting) {
              setOpen(false);
              setMethod(null);
            }
          }
        }
      } else if (snapshot.state === "cancelled") {
        setFeedback({
          tone: "error",
          message: installing ? "Install cancelled." : "Sign-in cancelled.",
        });
      } else if (snapshot.state === "timed_out") {
        setFeedback({
          tone: "error",
          message:
            snapshot.message ??
            (installing ? "The install timed out." : "The sign-in timed out."),
          hint: snapshot.hint ?? undefined,
        });
      } else {
        setFeedback({
          tone: "error",
          message:
            snapshot.message ??
            (installing ? "The install did not finish." : "The sign-in did not finish."),
          hint: snapshot.hint ?? undefined,
        });
      }
      return;
    }
  }

  async function startSignIn() {
    if (!draft.provider || busy) return;
    setBusyAction("login");
    setFeedback(null);
    try {
      const snapshot = await request<OnboardingJob>("auth-login", {
        provider: draft.provider,
      });
      if (!mounted.current) return;
      setJob(snapshot);
      if (snapshot.oauth_url) {
        window.open(snapshot.oauth_url, "_blank", "noopener,noreferrer");
      }
      await pollJob("auth-login-status", snapshot.job_id, draft.provider);
    } catch (caught) {
      if (!mounted.current) return;
      setBusyAction(null);
      setFeedback({ tone: "error", message: errorMessage(caught) });
    }
  }

  async function startInstall() {
    if (!draft.provider || busy) return;
    const finishAfterInstall = savedForInstall === draft.provider;
    setBusyAction("install");
    setFeedback(null);
    try {
      const snapshot = await request<OnboardingJob>("harness-install", {
        provider: draft.provider,
      });
      if (!mounted.current) return;
      setJob(snapshot);
      await pollJob(
        "harness-install-status",
        snapshot.job_id,
        draft.provider,
        finishAfterInstall,
      );
    } catch (caught) {
      if (!mounted.current) return;
      setBusyAction(null);
      setFeedback({ tone: "error", message: errorMessage(caught) });
    }
  }

  async function cancelSignIn() {
    if (!job?.job_id || cancelBusy) return;
    pollToken.current += 1;
    setCancelBusy(true);
    try {
      await request<OnboardingJob>("auth-login-cancel", { job_id: job.job_id });
    } catch (caught) {
      setFeedback({ tone: "error", message: errorMessage(caught) });
    } finally {
      if (mounted.current) {
        setBusyAction(null);
        setCancelBusy(false);
        setJob(null);
      }
    }
  }

  async function testAndSave() {
    if (!method || method === "subscription" || busy) return;
    setBusyAction("save");
    setFeedback(null);
    try {
      const probe = await request<AuthProbeResult>(
        "auth-test",
        buildSetupDraft(method, draft),
      );
      if (!probe.ok) {
        setFeedback({
          tone: "error",
          message: probe.message || "The connection test failed.",
          hint: probe.hint || undefined,
        });
        return;
      }
      const saved = await request<AuthSaveResult>(
        "auth-save",
        buildSaveArgs(method, draft),
      );
      if (!mounted.current) return;
      setStorage(saved.storage);
      // Re-read the plan after saving: a save can land before the first plan
      // request returns, and connecting to a missing harness would fail on the
      // first turn instead of installing it here.
      const currentPlan = await refreshPlan(saved.provider);
      if (!mounted.current) return;
      if (currentPlan && !currentPlan.installed) {
        const notice = prerequisiteNotice(currentPlan);
        if (currentPlan.supported && !notice) {
          setSavedForInstall(saved.provider);
          setFeedback({
            tone: "ok",
            message: `Saved. Install ${providerLabel(saved.provider)} to finish.`,
          });
        } else {
          setFeedback({
            tone: "ok",
            message: `Saved. ${notice ?? `${currentPlan.name} is not installed yet.`}`,
          });
        }
        return;
      }
      setFeedback({ tone: "ok", message: "Connected. It is ready to use." });
      await onConnected(saved.provider);
      if (mounted.current && onStartChatting) {
        setOpen(false);
        setMethod(null);
      }
    } catch (caught) {
      if (mounted.current) setFeedback({ tone: "error", message: errorMessage(caught) });
    } finally {
      if (mounted.current) setBusyAction(null);
    }
  }

  async function fetchModels() {
    if (!method || method === "subscription" || busy) return;
    setBusyAction("models");
    setFeedback(null);
    try {
      const probe = await request<AuthProbeResult>(
        "gateway-models-fetch",
        buildSetupDraft(method, draft),
      );
      if (!mounted.current) return;
      if (!probe.ok) {
        setFeedback({
          tone: "error",
          message: probe.message || "Could not load the model list.",
          hint: probe.hint || undefined,
        });
        return;
      }
      setModels(probe.models);
      setFeedback({
        tone: "ok",
        message:
          probe.models.length > 0
            ? `Found ${probe.models.length} models.`
            : probe.hint || "The gateway did not list any models.",
      });
    } catch (caught) {
      if (mounted.current) setFeedback({ tone: "error", message: errorMessage(caught) });
    } finally {
      if (mounted.current) setBusyAction(null);
    }
  }

  const methodInfo = setupMethod(method);
  const missingNotice = plan ? prerequisiteNotice(plan) : null;
  const oauthUrl = job?.oauth_url ?? null;
  const deviceCode = job?.device_code ?? null;
  const jobRunning = job?.state === "running";

  function renderProviderRow(providers: string[]) {
    return (
      <div className="provider-setup__providers" role="group" aria-label="Provider">
        {providers.map((id) => (
          <button
            key={id}
            type="button"
            className="provider-setup__provider"
            data-setup-provider={id}
            aria-pressed={draft.provider === id}
            disabled={busy}
            onClick={() => selectProvider(id)}
          >
            <BrandLogo id={id} size={16} />
            <span>{providerLabel(id)}</span>
          </button>
        ))}
      </div>
    );
  }

  function renderSubscription() {
    const installed = plan?.installed === true;
    const canInstall = plan !== null && plan.supported && !installed && !missingNotice;
    const canSignIn = plan ? plan.supported && installed : !planLoading;
    return (
      <>
        {renderProviderRow(methodInfo?.providers ?? [])}
        {planLoading ? (
          <LoadingLine className="provider-setup__note">
            Checking installation...
          </LoadingLine>
        ) : plan ? (
          <p
            className="provider-setup__note"
            data-install-plan={installed ? "installed" : "missing"}
          >
            {installed
              ? `${plan.name} is installed${plan.version ? `, version ${plan.version}` : ""}.`
              : missingNotice ?? `${plan.name} is not installed yet.`}
          </p>
        ) : null}
        <div className="provider-setup__actions">
          {canInstall ? (
            <button
              type="button"
              className="provider-setup__primary"
              data-action="harness-install-start"
              disabled={busy}
              aria-busy={busyAction === "install" || undefined}
              onClick={() => void startInstall()}
            >
              {busyAction === "install" ? (
                <BusyLabel>Installing...</BusyLabel>
              ) : (
                `Install ${providerLabel(draft.provider)}`
              )}
            </button>
          ) : null}
          {canSignIn ? (
            <button
              type="button"
              className="provider-setup__primary"
              data-action="auth-login-start"
              disabled={busy}
              aria-busy={busyAction === "login" || undefined}
              onClick={() => void startSignIn()}
            >
              {busyAction === "login" ? (
                <BusyLabel>Signing in...</BusyLabel>
              ) : (
                "Sign in"
              )}
            </button>
          ) : null}
        </div>
      </>
    );
  }

  function renderInstallNotice() {
    if (method === "subscription" || !plan || plan.installed) return null;
    const notice = prerequisiteNotice(plan);
    const saved = savedForInstall === draft.provider;
    return (
      <>
        <p className="provider-setup__note" data-install-plan="missing">
          {notice ?? `${plan.name} is not installed yet.`}
        </p>
        {plan.supported && !notice && !saved ? (
          <div className="provider-setup__actions">
            <button
              type="button"
              className="provider-setup__secondary"
              data-action="harness-install-start"
              disabled={busy}
              aria-busy={busyAction === "install" || undefined}
              onClick={() => void startInstall()}
            >
              {busyAction === "install" ? (
                <BusyLabel>Installing...</BusyLabel>
              ) : (
                `Install ${providerLabel(draft.provider)}`
              )}
            </button>
          </div>
        ) : null}
      </>
    );
  }

  function renderJob() {
    if (!jobRunning) return null;
    return (
      <div className="provider-setup__job" data-auth-job={job?.kind}>
        {deviceCode ? (
          <p className="provider-setup__device">
            <span>Enter this code in the browser</span>
            <code data-device-code>{deviceCode}</code>
          </p>
        ) : null}
        {oauthUrl ? (
          <button
            type="button"
            className="provider-setup__secondary"
            data-action="open-oauth-url"
            onClick={() => window.open(oauthUrl, "_blank", "noopener,noreferrer")}
          >
            <ExternalLinkIcon aria-hidden width={12} height={12} />
            Open sign-in page
          </button>
        ) : null}
        <p className="provider-setup__note loading-line" role="status" aria-busy="true">
          <Spinner />
          {job?.message || (job?.kind === "install" ? "Installing..." : "Waiting for sign-in...")}
        </p>
        {job?.kind === "login" ? (
          <button
            type="button"
            className="provider-setup__secondary"
            data-action="auth-login-cancel"
            onClick={() => void cancelSignIn()}
            disabled={cancelBusy}
            aria-busy={cancelBusy || undefined}
          >
            {cancelBusy ? <BusyLabel>Cancelling...</BusyLabel> : "Cancel"}
          </button>
        ) : null}
      </div>
    );
  }

  function renderDirectFields() {
    if (method === "bedrock") {
      return (
        <>
          {renderProviderRow(methodInfo?.providers ?? [])}
          <Field label="Region">
            {customRegion ? (
              <input
                name="awsRegion"
                type="text"
                value={draft.region}
                placeholder="us-east-1"
                onChange={(event) => patchDraft({ region: event.target.value })}
                onInput={(event) => patchDraft({ region: event.currentTarget.value })}
              />
            ) : (
              <select
                name="awsRegion"
                value={draft.region}
                onChange={(event) => {
                  if (event.target.value === "__custom") {
                    setCustomRegion(true);
                    return;
                  }
                  patchDraft({ region: event.target.value });
                }}
              >
                {AWS_REGIONS.map((region) => (
                  <option key={region} value={region}>
                    {region}
                  </option>
                ))}
                <option value="__custom">Other region...</option>
              </select>
            )}
          </Field>
          <Field label="AWS profile">
            {customAwsProfile ? (
              <input
                name="awsProfile"
                type="text"
                value={draft.awsProfile}
                placeholder="default"
                onChange={(event) => patchDraft({ awsProfile: event.target.value })}
                onInput={(event) => patchDraft({ awsProfile: event.currentTarget.value })}
              />
            ) : (
              <select
                name="awsProfile"
                value={draft.awsProfile}
                onChange={(event) => {
                  if (event.target.value === "__custom") {
                    setCustomAwsProfile(true);
                    return;
                  }
                  patchDraft({ awsProfile: event.target.value });
                }}
              >
                <option value="">Default profile</option>
                {(options?.aws_profiles ?? []).map((profile) => (
                  <option key={profile} value={profile}>
                    {profile}
                  </option>
                ))}
                <option value="__custom">Other profile...</option>
              </select>
            )}
          </Field>
        </>
      );
    }
    if (method === "vertex") {
      return (
        <>
          {renderProviderRow(methodInfo?.providers ?? [])}
          <Field label="Google Cloud project">
            <input
              name="gcpProject"
              type="text"
              value={draft.projectId}
              placeholder="my-project"
              onChange={(event) => patchDraft({ projectId: event.target.value })}
              onInput={(event) => patchDraft({ projectId: event.currentTarget.value })}
            />
          </Field>
          <Field label="Region">
            <select
              name="vertexRegion"
              value={draft.region}
              onChange={(event) => patchDraft({ region: event.target.value })}
              onInput={(event) => patchDraft({ region: event.currentTarget.value })}
            >
              {VERTEX_REGIONS.map((region) => (
                <option key={region} value={region}>
                  {region}
                </option>
              ))}
            </select>
          </Field>
          <Field label="Credentials file">
            <input
              name="credentialsFile"
              type="text"
              value={draft.credentialsFile}
              placeholder={options?.gcp_adc_present ? "Using application default credentials" : "~/path/to/credentials.json"}
              onChange={(event) => patchDraft({ credentialsFile: event.target.value })}
              onInput={(event) => patchDraft({ credentialsFile: event.currentTarget.value })}
            />
          </Field>
        </>
      );
    }
    if (method === "azure") {
      return (
        <>
          {renderProviderRow(methodInfo?.providers ?? [])}
          <Field label="Endpoint URL">
            <input
              name="azureEndpoint"
              type="url"
              value={draft.endpoint}
              placeholder="https://your-resource.openai.azure.com"
              autoComplete="off"
              spellCheck={false}
              onChange={(event) => patchDraft({ endpoint: event.target.value })}
              onInput={(event) => patchDraft({ endpoint: event.currentTarget.value })}
            />
          </Field>
          <Field label="API key">
            <input
              name="providerApiKey"
              type="password"
              value={draft.key}
              autoComplete="off"
              onChange={(event) => patchDraft({ key: event.target.value })}
              onInput={(event) => patchDraft({ key: event.currentTarget.value })}
            />
          </Field>
          <Field label="Deployment or model">
            <input
              name="azureModel"
              type="text"
              value={draft.model}
              placeholder="Optional"
              autoComplete="off"
              onChange={(event) => patchDraft({ model: event.target.value })}
              onInput={(event) => patchDraft({ model: event.currentTarget.value })}
            />
          </Field>
        </>
      );
    }
    if (method === "gateway") {
      return (
        <>
          {renderProviderRow(methodInfo?.providers ?? [])}
          <Field label="Profile name">
            <input
              name="gatewayProfile"
              type="text"
              value={draft.profile}
              placeholder="default"
              autoComplete="off"
              spellCheck={false}
              onChange={(event) => patchDraft({ profile: event.target.value })}
              onInput={(event) => patchDraft({ profile: event.currentTarget.value })}
            />
          </Field>
          <Field label="Base URL">
            <input
              name="gatewayEndpoint"
              type="url"
              value={draft.endpoint}
              placeholder="http://localhost:4000/v1"
              autoComplete="off"
              spellCheck={false}
              onChange={(event) => patchDraft({ endpoint: event.target.value })}
              onInput={(event) => patchDraft({ endpoint: event.currentTarget.value })}
            />
          </Field>
          <Field label="API key">
            <input
              name="providerApiKey"
              type="password"
              value={draft.key}
              autoComplete="off"
              onChange={(event) => patchDraft({ key: event.target.value })}
              onInput={(event) => patchDraft({ key: event.currentTarget.value })}
            />
          </Field>
          <div className="provider-setup__actions">
            <button
              type="button"
              className="provider-setup__secondary"
              data-action="gateway-fetch-models"
              disabled={busy || !draft.endpoint.trim()}
              aria-busy={busyAction === "models" || undefined}
              onClick={() => void fetchModels()}
            >
              {busyAction === "models" ? (
                <BusyLabel>Fetching...</BusyLabel>
              ) : (
                "Fetch models"
              )}
            </button>
          </div>
          {models.length > 0 ? (
            <Field label="Default model">
              <select
                name="gatewayModel"
                value={draft.model}
                onChange={(event) => patchDraft({ model: event.target.value })}
                onInput={(event) => patchDraft({ model: event.currentTarget.value })}
              >
                <option value="">Gateway default</option>
                {models.map((entry) => (
                  <option key={entry} value={entry}>
                    {entry}
                  </option>
                ))}
              </select>
            </Field>
          ) : null}
        </>
      );
    }
    if (method === "vercel") {
      return (
        <>
          {renderProviderRow(methodInfo?.providers ?? [])}
          <Field label="Endpoint URL">
            <input
              name="vercelEndpoint"
              type="url"
              value={draft.endpoint}
              autoComplete="off"
              spellCheck={false}
              onChange={(event) => patchDraft({ endpoint: event.target.value })}
              onInput={(event) => patchDraft({ endpoint: event.currentTarget.value })}
            />
          </Field>
          <Field label="API key">
            <input
              name="providerApiKey"
              type="password"
              value={draft.key}
              autoComplete="off"
              onChange={(event) => patchDraft({ key: event.target.value })}
              onInput={(event) => patchDraft({ key: event.currentTarget.value })}
            />
          </Field>
        </>
      );
    }
    // --api-key
    return (
      <>
        {renderProviderRow(methodInfo?.providers ?? [])}
        <Field label="API key">
          <input
            name="providerApiKey"
            type="password"
            value={draft.key}
            autoComplete="off"
            onChange={(event) => patchDraft({ key: event.target.value })}
            onInput={(event) => patchDraft({ key: event.currentTarget.value })}
          />
        </Field>
      </>
    );
  }

  if (ready && !open) {
    const onboarding = Boolean(onStartChatting);
    return (
      <section
        className="provider-setup"
        data-provider-setup="ready"
        aria-labelledby="provider-setup-heading"
      >
        <div className="provider-setup__head">
          <h2 id="provider-setup-heading">{onboarding ? "Get started" : "Connected"}</h2>
          {onDismiss ? (
            <button
              type="button"
              className="provider-setup__close"
              data-action="dismiss-provider-setup"
              aria-label="Close"
              title="Close"
              onClick={onDismiss}
            >
              <Cross2Icon aria-hidden width={14} height={14} />
            </button>
          ) : null}
        </div>
        {onboarding ? (
          <ol className="provider-setup__steps">
            <li data-setup-step="project" data-state="done">
              <CheckIcon aria-hidden width={14} height={14} />
              <span className="provider-setup__step-label">Choose a project</span>
              {projectName ? (
                <span className="provider-setup__step-detail">{projectName}</span>
              ) : null}
            </li>
            <li data-setup-step="connect" data-state="done">
              <CheckIcon aria-hidden width={14} height={14} />
              <span className="provider-setup__step-label">Connect AI</span>
              <span className="provider-setup__step-detail">
                <BrandLogo id={ready.id} size={14} />
                {ready.name}
              </span>
              <button
                type="button"
                className="provider-setup__link"
                data-action="add-provider"
                onClick={() => setOpen(true)}
              >
                Add provider
              </button>
            </li>
            <li data-setup-step="thread">
              <span className="provider-setup__step-dot" aria-hidden="true" />
              <button
                type="button"
                className="provider-setup__primary"
                data-action="start-chatting"
                onClick={onStartChatting}
              >
                Start a thread
              </button>
            </li>
            {onDemo ? (
              <li data-setup-step="demo">
                <span className="provider-setup__step-dot" aria-hidden="true" />
                <button
                  type="button"
                  className="provider-setup__secondary"
                  data-action="run-orchestration-demo"
                  onClick={onDemo}
                >
                  Run the orchestration demo
                </button>
              </li>
            ) : null}
          </ol>
        ) : (
          <div className="provider-setup__ready">
            <span className="provider-setup__ready-name">
              <BrandLogo id={ready.id} size={18} />
              <span>{ready.name}</span>
              <CheckIcon aria-hidden width={14} height={14} />
            </span>
            <div className="provider-setup__actions">
              <button
                type="button"
                className="provider-setup__secondary"
                data-action="add-provider"
                onClick={() => setOpen(true)}
              >
                Add provider
              </button>
            </div>
          </div>
        )}
        {onboarding && onTour ? (
          <button
            type="button"
            className="provider-setup__tour"
            data-action="start-tour"
            onClick={onTour}
          >
            Take the tour
          </button>
        ) : null}
      </section>
    );
  }

  return (
    <section
      className="provider-setup"
      data-provider-setup={ready && !open ? "ready" : "choose"}
      aria-labelledby="provider-setup-heading"
      aria-busy={(options === null && !optionsError) || undefined}
    >
      <div className="provider-setup__head">
        <h2 id="provider-setup-heading">Connect AI</h2>
        {options === null && !optionsError ? (
          <Spinner label="Checking available accounts" />
        ) : null}
        {onDismiss ? (
          <button
            type="button"
            className="provider-setup__close"
            data-action="dismiss-provider-setup"
            aria-label="Close"
            title="Close"
            onClick={onDismiss}
          >
            <Cross2Icon aria-hidden width={14} height={14} />
          </button>
        ) : null}
      </div>
      {!method ? (
        <ul className="provider-setup__methods">
          {SETUP_METHODS.map((entry) => (
            <li key={entry.id}>
              <button
                type="button"
                className="provider-setup__method"
                data-setup-method={entry.id}
                title={entry.hint}
                onClick={() => chooseMethod(entry.id)}
              >
                <span className="provider-setup__method-logos" aria-hidden="true">
                  {entry.providers.slice(0, 4).map((id) => (
                    <BrandLogo key={id} id={id} size={14} />
                  ))}
                </span>
                <span className="provider-setup__method-label">{entry.label}</span>
                <ChevronRightIcon aria-hidden width={12} height={12} />
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <form
          className="provider-setup__sheet"
          data-provider-sheet={method}
          aria-busy={busy || undefined}
          onSubmit={(event) => {
            event.preventDefault();
            void testAndSave();
          }}
        >
          <div className="provider-setup__sheet-head">
            <button
              type="button"
              className="provider-setup__back"
              data-action="provider-setup-back"
              disabled={busy}
              onClick={backToMethods}
            >
              Back
            </button>
            <span className="provider-setup__sheet-label">{methodInfo?.label}</span>
          </div>
          {method === "subscription" ? renderSubscription() : renderDirectFields()}
          {renderInstallNotice()}
          {feedback ? (
            <p
              className="provider-setup__feedback"
              data-provider-feedback={feedback.tone}
              role={feedback.tone === "error" ? "alert" : "status"}
            >
              {feedback.tone === "error" ? (
                <ExclamationTriangleIcon aria-hidden width={13} height={13} />
              ) : null}
              <span>
                {transportDetailMessage(feedback.message)}
                {feedback.hint ? (
                  <span className="provider-setup__hint">{feedback.hint}</span>
                ) : null}
              </span>
            </p>
          ) : null}
          {renderJob()}
          {method !== "subscription" ? (
            <div className="provider-setup__actions">
              {savedForInstall === draft.provider &&
              plan &&
              plan.supported &&
              !plan.installed &&
              !prerequisiteNotice(plan) ? (
                <button
                  type="button"
                  className="provider-setup__primary"
                  data-action="harness-install-start"
                  disabled={busy}
                  aria-busy={busyAction === "install" || undefined}
                  onClick={() => void startInstall()}
                >
                  {busyAction === "install" ? (
                    <BusyLabel>Installing...</BusyLabel>
                  ) : (
                    `Install ${providerLabel(draft.provider)}`
                  )}
                </button>
              ) : (
                <button
                  type="submit"
                  className="provider-setup__primary"
                  data-action="provider-test-save"
                  disabled={busy}
                  aria-busy={busyAction === "save" || undefined}
                >
                  {busyAction === "save" ? (
                    <BusyLabel>Testing...</BusyLabel>
                  ) : (
                    "Test and save"
                  )}
                </button>
              )}
            </div>
          ) : null}
        </form>
      )}
      {optionsError ? (
        <p className="provider-setup__feedback" data-provider-feedback="error">
          {transportDetailMessage(optionsError)}
        </p>
      ) : null}
      <details className="provider-setup__tech" data-provider-tech>
        <summary>Technical details</summary>
        <dl>
          <dt>Secrets</dt>
          <dd>
            {storage === "keychain"
              ? "Saved in the system keychain."
              : storage === "env-file"
                ? "Saved in the local secrets file."
                : options?.keychain_available
                  ? "System keychain, with a local secrets file fallback."
                  : "Local secrets file."}
          </dd>
          <dt>Secrets file</dt>
          <dd>{options?.env_file_path ?? "~/secrets.env"}</dd>
        </dl>
      </details>
    </section>
  );
}
