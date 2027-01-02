use std::fmt;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum ProviderId {
    Claude,
    Codex,
    Cursor,
    Grok,
    OpenCode,
    Antigravity,
}

/// A provider name as stored or configured. Built-in harnesses map to
/// `ProviderId`; a configured agent that Baton does not know yet keeps its own
/// name instead of being silently rewritten to a built-in one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProviderKey(String);

impl ProviderKey {
    /// Validates a name that came from outside Baton: config, CLI, ACP.
    pub fn parse(value: &str) -> Option<ProviderKey> {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            return None;
        }
        let valid = trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '/'));
        valid.then(|| ProviderKey(trimmed.to_string()))
    }

    /// A value read back from the store. Storage only ever holds what Baton or
    /// a validated config wrote, so this never rewrites an unknown name.
    pub fn from_stored(value: &str) -> ProviderKey {
        ProviderKey(value.trim().to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn builtin(&self) -> Option<ProviderId> {
        ProviderId::parse(&self.0)
    }

    /// How this harness takes a reasoning effort. A configured agent runs
    /// through the ACP adapter and may advertise a thinking level, whatever
    /// built-in fallback its thread row carries.
    pub fn effort_kind(&self) -> EffortKind {
        match self.builtin() {
            Some(provider) => provider.effort_kind(),
            None => EffortKind::Acp,
        }
    }

    pub fn supports_effort(&self) -> bool {
        matches!(
            self.effort_kind(),
            EffortKind::Cli | EffortKind::Acp | EffortKind::Variant
        )
    }
}

impl From<&ProviderKey> for ProviderKey {
    fn from(key: &ProviderKey) -> Self {
        key.clone()
    }
}

impl From<ProviderId> for ProviderKey {
    fn from(provider: ProviderId) -> Self {
        ProviderKey(provider.as_str().to_string())
    }
}

impl fmt::Display for ProviderKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl ProviderId {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProviderId::Claude => "claude",
            ProviderId::Codex => "codex",
            ProviderId::Cursor => "cursor",
            ProviderId::Grok => "grok",
            ProviderId::OpenCode => "opencode",
            ProviderId::Antigravity => "antigravity",
        }
    }

    pub fn parse(value: &str) -> Option<ProviderId> {
        match value {
            "claude" => Some(ProviderId::Claude),
            "codex" => Some(ProviderId::Codex),
            "cursor" => Some(ProviderId::Cursor),
            "grok" => Some(ProviderId::Grok),
            "opencode" => Some(ProviderId::OpenCode),
            "antigravity" => Some(ProviderId::Antigravity),
            _ => None,
        }
    }

    pub fn binary_name(self) -> &'static str {
        match self {
            ProviderId::Claude => "claude",
            ProviderId::Codex => "codex",
            ProviderId::Cursor => "cursor-agent",
            ProviderId::Grok => "grok",
            ProviderId::OpenCode => "opencode",
            ProviderId::Antigravity => "agy",
        }
    }

    pub fn effort_kind(self) -> EffortKind {
        match self {
            ProviderId::Codex | ProviderId::Claude => EffortKind::Cli,
            ProviderId::Cursor | ProviderId::Grok => EffortKind::Acp,
            ProviderId::Antigravity => EffortKind::ModelLevel,
            ProviderId::OpenCode => EffortKind::Variant,
        }
    }

    pub fn supports_effort(self) -> bool {
        matches!(
            self.effort_kind(),
            EffortKind::Cli | EffortKind::Acp | EffortKind::Variant
        )
    }

    pub fn supports_native_rewind(self) -> bool {
        matches!(self, ProviderId::Codex | ProviderId::OpenCode)
    }

    pub fn all() -> &'static [ProviderId] {
        &[
            ProviderId::Claude,
            ProviderId::Codex,
            ProviderId::Cursor,
            ProviderId::Grok,
            ProviderId::OpenCode,
            ProviderId::Antigravity,
        ]
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where a harness accepts a reasoning effort. A CLI harness takes it as a
/// launch flag, an ACP harness as a thought_level config option, Antigravity
/// encodes it in the model id, and OpenCode names a per-model variant in its
/// session and prompt payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffortKind {
    Cli,
    Acp,
    ModelLevel,
    Variant,
}

/// Reasoning effort values are passed to provider CLIs as single tokens. Keep
/// the accepted alphabet narrow so a plan file cannot smuggle argument syntax.
pub const EFFORT_VALUES: [&str; 6] = ["default", "low", "medium", "high", "xhigh", "max"];
pub const CODEX_EFFORT_VALUES: [&str; 7] = [
    "default",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "persistent",
];
/// OpenCode's model variants. `default` keeps the model's own default; the
/// rest are the ladder models publish, minus `none`, which Baton treats as
/// clearing the effort. The live catalog can list any other variant id.
pub const OPENCODE_EFFORT_VALUES: [&str; 7] = [
    "default", "minimal", "low", "medium", "high", "xhigh", "max",
];

/// The effort picker values a provider accepts. Codex adds `persistent`,
/// OpenCode adds `minimal`.
pub fn effort_values(provider: &ProviderKey) -> &'static [&'static str] {
    match provider.builtin() {
        Some(ProviderId::Codex) => &CODEX_EFFORT_VALUES,
        Some(ProviderId::OpenCode) => &OPENCODE_EFFORT_VALUES,
        _ => &EFFORT_VALUES,
    }
}

pub fn is_effort_clear(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "default" | "off" | "none"
    )
}

pub fn normalize_reasoning_effort(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    Default,
    AcceptEdits,
    BypassPermissions,
    Plan,
}

impl PermissionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::BypassPermissions => "bypassPermissions",
            PermissionMode::Plan => "plan",
        }
    }

    pub fn parse(value: &str) -> Option<PermissionMode> {
        match value {
            "default" => Some(PermissionMode::Default),
            "acceptEdits" => Some(PermissionMode::AcceptEdits),
            "bypassPermissions" => Some(PermissionMode::BypassPermissions),
            "plan" => Some(PermissionMode::Plan),
            _ => None,
        }
    }

    /// Privilege order used by a grant ceiling. Plan is read-only, Default
    /// asks before changes, AcceptEdits auto-approves edits, and
    /// BypassPermissions skips checks.
    pub fn privilege(self) -> u8 {
        match self {
            PermissionMode::Plan => 0,
            PermissionMode::Default => 1,
            PermissionMode::AcceptEdits => 2,
            PermissionMode::BypassPermissions => 3,
        }
    }

    /// True when a thread may run under a grant minted with this ceiling.
    pub fn within_ceiling(self, ceiling: PermissionMode) -> bool {
        self.privilege() <= ceiling.privilege()
    }
}

impl fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionMode {
    #[default]
    Single,
    Orchestrate,
}

impl SessionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionMode::Single => "single",
            SessionMode::Orchestrate => "orchestrate",
        }
    }

    pub fn parse(value: &str) -> Option<SessionMode> {
        match value {
            "single" => Some(SessionMode::Single),
            "orchestrate" => Some(SessionMode::Orchestrate),
            _ => None,
        }
    }
}

impl fmt::Display for SessionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The lifecycle a thread goal is in. Baton's local `/goal` command only
/// produces active, paused, or cleared; a provider goal frame can also report
/// blocked, limited, or complete. A completed goal stays stored until cleared
/// or replaced, but the banner hides it like Orca.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GoalStatus {
    #[default]
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
}

impl GoalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            GoalStatus::Active => "active",
            GoalStatus::Paused => "paused",
            GoalStatus::Blocked => "blocked",
            GoalStatus::UsageLimited => "usage_limited",
            GoalStatus::BudgetLimited => "budget_limited",
            GoalStatus::Complete => "complete",
        }
    }

    /// Accepts Baton's stored spelling, Orca's camelCase provider spelling,
    /// and a bare `limited` for a provider that does not split the cause.
    pub fn parse(value: &str) -> Option<GoalStatus> {
        match value.trim() {
            "active" => Some(GoalStatus::Active),
            "paused" => Some(GoalStatus::Paused),
            "blocked" => Some(GoalStatus::Blocked),
            "usageLimited" | "usage_limited" | "limited" => Some(GoalStatus::UsageLimited),
            "budgetLimited" | "budget_limited" => Some(GoalStatus::BudgetLimited),
            "complete" | "completed" => Some(GoalStatus::Complete),
            _ => None,
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, GoalStatus::Active)
    }

    pub fn is_paused(self) -> bool {
        matches!(self, GoalStatus::Paused)
    }

    /// The goal clock freezes for every state except active.
    pub fn freezes_clock(self) -> bool {
        !self.is_active()
    }
}

impl fmt::Display for GoalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    Subscription,
    Api,
}

impl AuthMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            AuthMode::Subscription => "subscription",
            AuthMode::Api => "api",
        }
    }

    pub fn parse(value: &str) -> Option<AuthMode> {
        match value {
            "subscription" => Some(AuthMode::Subscription),
            "api" => Some(AuthMode::Api),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnPhase {
    Queued,
    Running,
    Settling,
    Completed,
    Failed,
    Interrupted,
    Unverified,
}

impl TurnPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            TurnPhase::Queued => "queued",
            TurnPhase::Running => "running",
            TurnPhase::Settling => "settling",
            TurnPhase::Completed => "completed",
            TurnPhase::Failed => "failed",
            TurnPhase::Interrupted => "interrupted",
            TurnPhase::Unverified => "unverified",
        }
    }

    pub fn parse(value: &str) -> Option<TurnPhase> {
        match value {
            "queued" => Some(TurnPhase::Queued),
            "running" => Some(TurnPhase::Running),
            "settling" => Some(TurnPhase::Settling),
            "completed" => Some(TurnPhase::Completed),
            "failed" => Some(TurnPhase::Failed),
            "interrupted" => Some(TurnPhase::Interrupted),
            "unverified" => Some(TurnPhase::Unverified),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TurnPhase::Completed
                | TurnPhase::Failed
                | TurnPhase::Interrupted
                | TurnPhase::Unverified
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RateLimitWindow {
    pub used_percent: i64,
    pub window_duration_mins: Option<i64>,
    /// Unix seconds reported by the provider.
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NamedRateLimitWindow {
    pub id: String,
    pub label: String,
    /// `session`, `weekly`, or the provider's own name for another window.
    pub kind: String,
    pub used_percent: i64,
    pub window_duration_mins: Option<i64>,
    /// Unix seconds reported by the provider.
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RateLimitSpend {
    /// `usd` or `credit`. An older server omits this for credits.
    pub unit: String,
    /// Decimal amount, or `unlimited` when the provider has no cap.
    pub limit: String,
    pub used: String,
    pub remaining_percent: i64,
    /// Unix seconds reported by the provider.
    pub resets_at: Option<i64>,
    /// The provider reports that its spend control has been reached.
    pub reached: Option<bool>,
}

/// Banked reset credits a provider offers for early limit recovery.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RateLimitResetCredits {
    pub available_count: i64,
    /// Unix seconds when the next available credit expires, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_expires_at: Option<i64>,
    /// Detailed available rows a provider returned for the picker. Older
    /// stored snapshots read as an empty list and fall back to a full reset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credits: Vec<RateLimitResetCredit>,
}

/// One available banked reset credit, when the provider returns detail rows.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RateLimitResetCredit {
    pub id: String,
    /// Unix seconds when the credit expires, when it expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Outcome of spending one banked reset credit through a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RateLimitResetCreditOutcome {
    Reset,
    NothingToReset,
    NoCredit,
    AlreadyRedeemed,
}

impl RateLimitResetCreditOutcome {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "reset" => Some(Self::Reset),
            "nothingToReset" => Some(Self::NothingToReset),
            "noCredit" => Some(Self::NoCredit),
            "alreadyRedeemed" => Some(Self::AlreadyRedeemed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RateLimitInfo {
    pub plan_type: Option<String>,
    pub primary: Option<RateLimitWindow>,
    pub secondary: Option<RateLimitWindow>,
    pub credits_balance: Option<String>,
    pub credits_unlimited: bool,
    /// Named groups and windows for a provider that reports more than the
    /// primary and secondary pair. An older stored snapshot reads as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<NamedRateLimitWindow>,
    /// Gateway or workspace spend control, when the provider reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend: Option<RateLimitSpend>,
    /// Banked reset credits. An older stored snapshot reads as None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_credits: Option<RateLimitResetCredits>,
    /// Local token and cost totals for a harness that exposes no account
    /// quota. An older stored snapshot reads as None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_usage: Option<LocalUsage>,
    /// When Baton received the snapshot, as an RFC 3339 timestamp.
    pub reported_at: String,
}

impl RateLimitInfo {
    /// True when the snapshot carries quota evidence, so a credit-only reply
    /// must not erase it.
    pub fn has_quota_evidence(&self) -> bool {
        self.plan_type.is_some()
            || self.primary.is_some()
            || self.secondary.is_some()
            || self.credits_balance.is_some()
            || self.credits_unlimited
            || !self.windows.is_empty()
            || self.spend.is_some()
            || self.local_usage.is_some()
    }

    /// True when the snapshot carries only an explicit banked-reset-credit
    /// summary. A quota-bearing reply keeps its own fields and still merges
    /// an omitted credit summary.
    pub fn is_reset_credits_only(&self) -> bool {
        self.reset_credits.is_some() && !self.has_quota_evidence()
    }

    /// Merges a sparse provider update with the latest snapshot for the same
    /// binding. A credit-only reply replaces the reset-credit summary and
    /// keeps prior quota evidence, including its report time so a reply that
    /// did not report the quota never makes it look fresh. A quota reply
    /// that omits reset credits keeps the prior count.
    pub fn merge_sparse_update(&self, previous: &RateLimitInfo) -> RateLimitInfo {
        if self.is_reset_credits_only() {
            if previous.has_quota_evidence() {
                let mut merged = previous.clone();
                merged.reset_credits = self.reset_credits.clone();
                return merged;
            }
            return self.clone();
        }
        let mut merged = self.clone();
        if merged.reset_credits.is_none() {
            merged.reset_credits = previous.reset_credits.clone();
        }
        merged
    }
}

/// Account-level usage a harness reports for its signed-in member. Codex
/// answers `account/usage/read`; other harnesses keep the explicit unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AccountUsageInfo {
    pub lifetime_tokens: Option<i64>,
    pub peak_daily_tokens: Option<i64>,
    pub longest_turn_secs: Option<i64>,
    pub current_streak_days: Option<i64>,
    pub longest_streak_days: Option<i64>,
    /// One row per active day, oldest or newest first as the provider sent it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub daily: Vec<AccountUsageDay>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AccountUsageDay {
    /// The provider's own date label, such as `2026-12-19`.
    pub date: String,
    pub tokens: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalUsage {
    pub sessions: u64,
    pub messages: u64,
    pub days: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_cost: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ApprovalChoice {
    pub id: String,
    pub label: String,
    pub kind: String,
}

impl ApprovalChoice {
    /// The provider decision this choice represents. Custom ACP options keep
    /// their own id so the adapter can map it back to its protocol.
    pub fn decision(&self) -> ApprovalDecision {
        match self.id.as_str() {
            "accept" => ApprovalDecision::Accept,
            "accept_always" => ApprovalDecision::AcceptAlways,
            "deny" => ApprovalDecision::Deny,
            _ => ApprovalDecision::Choose(self.id.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct QuestionOption {
    /// Stable per-prompt id. The TUI answers with this id; adapters map it
    /// back to the provider's own value.
    pub id: String,
    pub label: String,
    pub description: String,
}

impl QuestionOption {
    pub fn with_id(
        id: impl Into<String>,
        label: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: description.into(),
        }
    }

    /// The harness answer for this option: the label, then the trimmed
    /// description after an em dash when the description adds information.
    /// The answer is capped at 1024 UTF-8 bytes by truncating the description
    /// on a character boundary and appending an ellipsis.
    pub fn answer_with_description(&self) -> String {
        const SEPARATOR: &str = " \u{2014} ";
        const MAX_ANSWER_BYTES: usize = 1024;

        let description = self.description.trim();
        if description.is_empty() || description == self.label {
            return self.label.clone();
        }
        if self.label.len() + SEPARATOR.len() + description.len() <= MAX_ANSWER_BYTES {
            return format!("{}{}{}", self.label, SEPARATOR, description);
        }
        let fixed = self.label.len() + SEPARATOR.len() + '\u{2026}'.len_utf8();
        if fixed >= MAX_ANSWER_BYTES {
            return self.label.clone();
        }
        let room = MAX_ANSWER_BYTES - fixed;
        let end = description.floor_char_boundary(room);
        if end == 0 {
            return self.label.clone();
        }
        format!("{}{}{}\u{2026}", self.label, SEPARATOR, &description[..end])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct QuestionPrompt {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub allow_custom: bool,
    pub multi_select: bool,
    /// The most listed options one multi-select answer may carry. `None` lets
    /// the answer use every option.
    pub max_selections: Option<usize>,
    pub secret: bool,
    /// The provider declared a one-line answer field. Line breaks fold to
    /// spaces and Shift+Enter or Alt+Enter submit instead of adding a line.
    pub single_line: bool,
}

impl QuestionPrompt {
    /// Fills an empty option id with its stable index. Called once before the
    /// question leaves the engine, so every client sees the same ids.
    pub fn assign_option_ids(&mut self) {
        for (index, option) in self.options.iter_mut().enumerate() {
            if option.id.is_empty() {
                option.id = format!("option-{index}");
            }
        }
    }

    /// The option an answer value names, by stable id or by its raw label.
    /// A custom answer names no option. An empty value and an unassigned
    /// empty option id never match, an exact id outranks a label, and an
    /// `option-N` value keeps its index meaning.
    pub fn option_for_answer(&self, value: &str) -> Option<&QuestionOption> {
        if value.is_empty() {
            return None;
        }
        if let Some(option) = self
            .options
            .iter()
            .find(|option| !option.id.is_empty() && option.id == value)
        {
            return Some(option);
        }
        if let Some(index) = value
            .strip_prefix("option-")
            .and_then(|value| value.parse::<usize>().ok())
        {
            return self.options.get(index);
        }
        self.options.iter().find(|option| option.label == value)
    }

    /// How many answer values name a listed option. Custom text that does not
    /// name one rides beside the selection cap instead of counting toward it.
    pub fn listed_answer_count(&self, answers: &[String]) -> usize {
        answers
            .iter()
            .filter(|value| self.option_for_answer(value).is_some())
            .count()
    }

    /// The provider label for one answer value. A custom value is returned
    /// unchanged.
    pub fn answer_label<'a>(&'a self, value: &'a str) -> &'a str {
        self.option_for_answer(value)
            .map(|option| option.label.as_str())
            .unwrap_or(value)
    }

    /// The harness answer for one answer value. A listed option carries its
    /// trimmed description; a custom value is returned unchanged.
    pub fn answer_with_description(&self, value: &str) -> String {
        self.option_for_answer(value)
            .map(QuestionOption::answer_with_description)
            .unwrap_or_else(|| value.to_string())
    }

    /// A prompt accepts listed option ids or labels and, when it allows custom
    /// text, any other string. An empty answer is allowed so a prompt can be
    /// skipped.
    pub fn accepts(&self, answers: &[String]) -> bool {
        if answers.is_empty() {
            return true;
        }
        if !self.multi_select && answers.len() > 1 {
            return false;
        }
        if self
            .max_selections
            .is_some_and(|max| self.listed_answer_count(answers) > max)
        {
            return false;
        }
        answers
            .iter()
            .all(|value| self.allow_custom || self.option_for_answer(value).is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionAnswer {
    pub id: String,
    pub answers: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanKind {
    #[default]
    Items,
    Markdown,
    File,
}

impl PlanKind {
    pub fn is_items(&self) -> bool {
        matches!(self, PlanKind::Items)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PlanEntry {
    pub content: String,
    pub status: String,
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "PlanKind::is_items")]
    pub kind: PlanKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

impl Default for PlanEntry {
    fn default() -> Self {
        Self {
            content: String::new(),
            status: "pending".to_string(),
            priority: None,
            kind: PlanKind::Items,
            uri: None,
        }
    }
}

impl PlanEntry {
    pub fn item(
        content: impl Into<String>,
        status: impl Into<String>,
        priority: Option<String>,
    ) -> Self {
        Self {
            content: content.into(),
            status: status.into(),
            priority,
            ..Self::default()
        }
    }

    pub fn markdown(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            kind: PlanKind::Markdown,
            ..Self::default()
        }
    }

    pub fn file(uri: impl Into<String>) -> Self {
        Self {
            uri: Some(uri.into()),
            kind: PlanKind::File,
            ..Self::default()
        }
    }
}

pub fn normalize_plan_status(status: &str) -> String {
    match status.trim() {
        "inProgress" | "in-progress" | "in_progress" => "in_progress".to_string(),
        "completed" => "completed".to_string(),
        "cancelled" | "canceled" => "cancelled".to_string(),
        "pending" => "pending".to_string(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Accept,
    AcceptAlways,
    Deny,
    Choose(String),
}

impl ApprovalDecision {
    /// Stable wire and audit spelling shared by the TUI and the remote host.
    pub fn as_str(&self) -> String {
        match self {
            ApprovalDecision::Accept => "accept".to_string(),
            ApprovalDecision::AcceptAlways => "accept_always".to_string(),
            ApprovalDecision::Deny => "deny".to_string(),
            ApprovalDecision::Choose(option) => format!("choose:{option}"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct TurnUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct NativeSessionRef {
    pub native_session_id: String,
    pub rollout_path: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_modes_order_under_a_ceiling() {
        assert!(PermissionMode::Plan.within_ceiling(PermissionMode::Default));
        assert!(PermissionMode::Default.within_ceiling(PermissionMode::Default));
        assert!(!PermissionMode::AcceptEdits.within_ceiling(PermissionMode::Default));
        assert!(PermissionMode::AcceptEdits.within_ceiling(PermissionMode::AcceptEdits));
        assert!(!PermissionMode::Default.within_ceiling(PermissionMode::Plan));
        assert!(PermissionMode::Plan.within_ceiling(PermissionMode::Plan));
        assert!(!PermissionMode::BypassPermissions.within_ceiling(PermissionMode::AcceptEdits));
    }

    #[test]
    fn question_prompts_accept_options_custom_text_and_one_choice() {
        let prompt = QuestionPrompt {
            id: "language".into(),
            header: "Language".into(),
            question: "Which language?".into(),
            options: vec![
                QuestionOption {
                    id: String::new(),
                    label: "Rust".into(),
                    description: String::new(),
                },
                QuestionOption {
                    id: String::new(),
                    label: "Go".into(),
                    description: String::new(),
                },
            ],
            allow_custom: false,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        };
        assert!(prompt.accepts(&[]));
        assert!(prompt.accepts(&["Rust".into()]));
        assert!(!prompt.accepts(&["Python".into()]));
        assert!(!prompt.accepts(&["Rust".into(), "Go".into()]));

        let custom = QuestionPrompt {
            allow_custom: true,
            ..prompt.clone()
        };
        assert!(custom.accepts(&["Python".into()]));

        let multi = QuestionPrompt {
            multi_select: true,
            max_selections: None,
            ..prompt
        };
        assert!(multi.accepts(&["Rust".into(), "Go".into()]));
    }

    #[test]
    fn a_multi_select_prompt_caps_its_listed_options() {
        let prompt = QuestionPrompt {
            id: "files".into(),
            header: "Files".into(),
            question: "Which files?".into(),
            options: vec![
                QuestionOption::with_id("a", "Alpha", ""),
                QuestionOption::with_id("b", "Beta", ""),
                QuestionOption::with_id("c", "Gamma", ""),
            ],
            allow_custom: true,
            multi_select: true,
            max_selections: Some(2),
            secret: false,
            single_line: false,
        };
        assert!(prompt.accepts(&["a".into(), "b".into()]));
        assert!(!prompt.accepts(&["a".into(), "b".into(), "c".into()]));
        assert!(
            prompt.accepts(&["a".into(), "another".into()]),
            "a custom answer does not count toward the listed option cap"
        );
        assert!(
            prompt.accepts(&["a".into(), "b".into(), "another".into()]),
            "custom text that names no option rides beside the listed cap"
        );
        assert!(
            !prompt.accepts(&["a".into(), "b".into(), "Gamma".into()]),
            "custom text that names an offered option counts toward the cap"
        );
        assert!(prompt.accepts(&["Alpha".into(), "Beta".into()]));
        assert!(prompt.accepts(&[]));
    }

    #[test]
    fn option_for_answer_prefers_an_exact_id_and_ignores_empty_values() {
        let prompt = QuestionPrompt {
            id: "pick".into(),
            header: "Pick".into(),
            question: "Pick one".into(),
            options: vec![
                QuestionOption::with_id("", "option-1", ""),
                QuestionOption::with_id("option-1", "Mirror", ""),
            ],
            allow_custom: true,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        };
        assert_eq!(
            prompt
                .option_for_answer("option-1")
                .map(|option| option.label.as_str()),
            Some("Mirror"),
            "an earlier label does not shadow an exact option id"
        );
        assert!(
            prompt.option_for_answer("").is_none(),
            "an empty value names no option"
        );

        let unassigned = QuestionPrompt {
            options: vec![QuestionOption::with_id("", "Rust", "")],
            ..prompt.clone()
        };
        assert!(
            unassigned.option_for_answer("").is_none(),
            "an empty value never matches an unassigned empty option id"
        );
        assert_eq!(
            unassigned
                .option_for_answer("option-0")
                .map(|option| option.label.as_str()),
            Some("Rust"),
            "an option-N value keeps its index meaning"
        );
        assert_eq!(
            unassigned
                .option_for_answer("Rust")
                .map(|option| option.label.as_str()),
            Some("Rust")
        );
    }

    #[test]
    fn question_answer_carries_a_trimmed_bounded_description() {
        let prompt = QuestionPrompt {
            id: "pick".into(),
            header: "Pick".into(),
            question: "Pick one".into(),
            options: vec![
                QuestionOption::with_id("option-0", "Whitespace", "  padded  "),
                QuestionOption::with_id("option-1", "Missing", ""),
                QuestionOption::with_id("option-2", "Same", "Same"),
                QuestionOption::with_id("option-3", "A", "界".repeat(2000)),
            ],
            allow_custom: true,
            multi_select: false,
            max_selections: None,
            secret: false,
            single_line: false,
        };
        assert_eq!(
            prompt.answer_with_description("option-0"),
            "Whitespace \u{2014} padded"
        );
        assert_eq!(prompt.answer_with_description("option-1"), "Missing");
        assert_eq!(prompt.answer_with_description("option-2"), "Same");
        let capped = prompt.answer_with_description("option-3");
        assert_eq!(capped.len(), 1023, "the answer is capped to 1 KiB");
        assert!(capped.starts_with("A \u{2014} "));
        assert!(capped.ends_with('\u{2026}'));
        assert!(
            capped.strip_suffix('\u{2026}').unwrap().ends_with('界'),
            "the description ends on a character boundary"
        );
        assert_eq!(
            prompt.answer_with_description("custom answer"),
            "custom answer"
        );
    }

    #[test]
    fn approval_choices_map_to_decisions_and_names() {
        let choice = |id: &str| ApprovalChoice {
            id: id.into(),
            label: id.into(),
            kind: "allow_once".into(),
        };
        assert_eq!(choice("accept").decision(), ApprovalDecision::Accept);
        assert_eq!(
            choice("accept_always").decision(),
            ApprovalDecision::AcceptAlways
        );
        assert_eq!(choice("deny").decision(), ApprovalDecision::Deny);
        assert_eq!(
            choice("opt-allow").decision(),
            ApprovalDecision::Choose("opt-allow".into())
        );
        assert_eq!(ApprovalDecision::Accept.as_str(), "accept");
        assert_eq!(ApprovalDecision::AcceptAlways.as_str(), "accept_always");
        assert_eq!(ApprovalDecision::Deny.as_str(), "deny");
        assert_eq!(
            ApprovalDecision::Choose("opt-allow".into()).as_str(),
            "choose:opt-allow"
        );
    }

    #[test]
    fn provider_key_keeps_an_unknown_name_verbatim() {
        let key = ProviderKey::from_stored("custom-agent");
        assert_eq!(key.as_str(), "custom-agent");
        assert_eq!(
            key.builtin(),
            None,
            "an unknown key must not become a built-in"
        );
        assert_eq!(key.to_string(), "custom-agent");
    }

    #[test]
    fn provider_key_maps_builtins_both_ways() {
        for provider in ProviderId::all() {
            let key = ProviderKey::from(*provider);
            assert_eq!(key.as_str(), provider.as_str());
            assert_eq!(key.builtin(), Some(*provider));
        }
    }

    #[test]
    fn provider_key_rejects_empty_and_odd_input() {
        assert!(ProviderKey::parse("").is_none());
        assert!(ProviderKey::parse("   ").is_none());
        assert!(ProviderKey::parse("has space").is_none());
        assert!(ProviderKey::parse("bad$name").is_none());
        assert!(ProviderKey::parse(&"x".repeat(65)).is_none());
        assert_eq!(
            ProviderKey::parse("claude").unwrap().builtin(),
            Some(ProviderId::Claude)
        );
    }

    #[test]
    fn only_terminal_phases_report_terminal() {
        for phase in [TurnPhase::Queued, TurnPhase::Running, TurnPhase::Settling] {
            assert!(!phase.is_terminal(), "{} must stay open", phase.as_str());
        }
        for phase in [
            TurnPhase::Completed,
            TurnPhase::Failed,
            TurnPhase::Interrupted,
            TurnPhase::Unverified,
        ] {
            assert!(phase.is_terminal(), "{} must be terminal", phase.as_str());
        }
    }

    #[test]
    fn reasoning_effort_is_normalized_and_provider_gated() {
        assert_eq!(
            normalize_reasoning_effort(" High "),
            Some("high".to_string())
        );
        assert_eq!(
            normalize_reasoning_effort("x-high"),
            Some("x-high".to_string())
        );
        assert_eq!(normalize_reasoning_effort(""), None);
        assert_eq!(normalize_reasoning_effort("high effort"), None);
        assert!(is_effort_clear(" default "));
        assert!(is_effort_clear("OFF"));
        assert!(!is_effort_clear("high"));
        assert!(ProviderId::Codex.supports_effort());
        assert!(ProviderId::Claude.supports_effort());
        assert!(ProviderId::OpenCode.supports_effort());
        assert!(ProviderId::Cursor.supports_effort());
        assert!(ProviderId::Grok.supports_effort());
        assert!(!ProviderId::Antigravity.supports_effort());
        assert_eq!(ProviderId::Cursor.effort_kind(), EffortKind::Acp);
        assert_eq!(ProviderId::OpenCode.effort_kind(), EffortKind::Variant);
        assert_eq!(
            ProviderId::Antigravity.effort_kind(),
            EffortKind::ModelLevel
        );
    }

    #[test]
    fn a_configured_agent_takes_effort_through_acp() {
        assert!(ProviderKey::parse("codex").unwrap().supports_effort());
        assert!(ProviderKey::parse("claude").unwrap().supports_effort());
        assert!(ProviderKey::parse("opencode").unwrap().supports_effort());
        assert!(ProviderKey::parse("my-agent").unwrap().supports_effort());
        assert_eq!(
            ProviderKey::parse("my-agent").unwrap().effort_kind(),
            EffortKind::Acp
        );
        assert!(!ProviderKey::parse("antigravity").unwrap().supports_effort());
    }

    #[test]
    fn plan_statuses_use_one_vocabulary() {
        assert_eq!(normalize_plan_status("inProgress"), "in_progress");
        assert_eq!(normalize_plan_status("in_progress"), "in_progress");
        assert_eq!(normalize_plan_status("completed"), "completed");
        assert_eq!(normalize_plan_status("pending"), "pending");
        assert_eq!(normalize_plan_status("custom"), "custom");
    }

    #[test]
    fn plan_kinds_round_trip_and_keep_the_items_wire_shape() {
        let item = PlanEntry::item("step", "pending", None);
        let value = serde_json::to_value(&item).unwrap();
        assert!(value.get("kind").is_none(), "{value}");
        assert!(value.get("uri").is_none(), "{value}");
        assert_eq!(serde_json::from_value::<PlanEntry>(value).unwrap(), item);

        let markdown = PlanEntry::markdown("# Ship it");
        let value = serde_json::to_value(&markdown).unwrap();
        assert_eq!(
            value.get("kind").and_then(|kind| kind.as_str()),
            Some("markdown")
        );
        assert_eq!(
            serde_json::from_value::<PlanEntry>(value).unwrap(),
            markdown
        );

        let file = PlanEntry::file("file:///workspace/PLAN.md");
        let value = serde_json::to_value(&file).unwrap();
        assert_eq!(
            value.get("kind").and_then(|kind| kind.as_str()),
            Some("file")
        );
        assert_eq!(
            value.get("uri").and_then(|uri| uri.as_str()),
            Some("file:///workspace/PLAN.md")
        );
        assert_eq!(serde_json::from_value::<PlanEntry>(value).unwrap(), file);

        let legacy = serde_json::from_value::<PlanEntry>(serde_json::json!({
            "content": "old",
            "status": "pending",
            "priority": null
        }))
        .unwrap();
        assert_eq!(legacy.kind, PlanKind::Items);
        assert_eq!(legacy.uri, None);
    }

    #[test]
    fn phase_strings_round_trip() {
        for phase in [
            TurnPhase::Queued,
            TurnPhase::Running,
            TurnPhase::Settling,
            TurnPhase::Completed,
            TurnPhase::Failed,
            TurnPhase::Interrupted,
            TurnPhase::Unverified,
        ] {
            assert_eq!(TurnPhase::parse(phase.as_str()), Some(phase));
        }
        assert_eq!(TurnPhase::parse("unknown"), None);
    }
}
