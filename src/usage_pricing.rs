use crate::types::TurnUsage;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TokenRates {
    pub input_cost_per_token: f64,
    pub output_cost_per_token: f64,
    /// None when unpublished; cost estimation falls back to input pricing while savings stay unknown.
    pub cache_read_cost_per_token: Option<f64>,
    pub cache_creation_cost_per_token: f64,
    /// Cache writes with a 1-hour TTL; the 5-minute rate when unpublished.
    pub cache_creation_1h_cost_per_token: f64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SpeedRates {
    pub standard: TokenRates,
    pub fast: Option<TokenRates>,
    pub ultrafast: Option<TokenRates>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ContextTier {
    pub threshold_tokens: i64,
    pub rate: SpeedRates,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelRate {
    pub rates: SpeedRates,
    /// Sorted by descending threshold.
    pub context_tiers: Vec<ContextTier>,
}

pub type RateTable = BTreeMap<String, ModelRate>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    ProviderReported,
    ModelPriced,
    Unpriced,
}

impl CostSource {
    pub fn as_str(self) -> &'static str {
        match self {
            CostSource::ProviderReported => "provider_reported",
            CostSource::ModelPriced => "model_priced",
            CostSource::Unpriced => "unpriced",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "provider_reported" => Some(CostSource::ProviderReported),
            "model_priced" => Some(CostSource::ModelPriced),
            "unpriced" => Some(CostSource::Unpriced),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageSpeed {
    Standard,
    Fast,
    Ultrafast,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CategoryCost {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PricedUsage {
    pub cost_usd: f64,
    pub cost_source: CostSource,
    pub category_cost_usd: Option<CategoryCost>,
    pub speed_premium_usd: f64,
    pub cache_savings_usd: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct PricedRecord {
    pub model: String,
    pub rate_model: Option<String>,
    pub totals: TurnUsage,
    pub cache_creation_1h_tokens: i64,
    pub speed: UsageSpeed,
    pub model_calls: Option<f64>,
    pub reported_cost_usd: Option<f64>,
}

const FIRST_PARTY_PROVIDERS: &[&str] = &[
    "anthropic",
    "deepseek",
    "gemini",
    "meta",
    "minimax",
    "mistral",
    "moonshot",
    "openai",
    "xai",
    "zai",
];

const UNPRICEABLE_MODELS: &[&str] = &[
    "<synthetic>",
    "synthetic",
    "opus",
    "sonnet",
    "haiku",
    "fable",
];

fn finite_number(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn context_tier_input_key() -> &'static regex::Regex {
    static KEY: OnceLock<regex::Regex> = OnceLock::new();
    KEY.get_or_init(|| {
        regex::Regex::new(
            r"^input_cost_per_token_above_(\d{1,7})k_tokens(?:_priority|_ultrafast)?$",
        )
        .expect("valid context tier key regex")
    })
}

// Missing cache write rates fall back to input pricing (1-hour to 5-minute); an unpublished cache read rate stays None.
fn read_token_rates(
    entry: &Map<String, Value>,
    suffix: &str,
    standard: Option<&TokenRates>,
    output_fallback: Option<f64>,
) -> Option<TokenRates> {
    let input = finite_number(entry.get(&format!("input_cost_per_token{suffix}")))?;
    let output =
        finite_number(entry.get(&format!("output_cost_per_token{suffix}"))).or(output_fallback)?;
    let cache_write_rate = |name: &str, field: fn(&TokenRates) -> f64, fallback: f64| {
        finite_number(entry.get(&format!("{name}{suffix}"))).unwrap_or_else(|| match standard {
            Some(standard) if standard.input_cost_per_token > 0.0 => {
                field(standard) / standard.input_cost_per_token * input
            }
            _ => fallback,
        })
    };
    let cache_read_cost_per_token =
        finite_number(entry.get(&format!("cache_read_input_token_cost{suffix}"))).or_else(|| {
            match standard {
                Some(standard)
                    if standard.cache_read_cost_per_token.is_some()
                        && standard.input_cost_per_token > 0.0 =>
                {
                    Some(
                        standard.cache_read_cost_per_token.unwrap() / standard.input_cost_per_token
                            * input,
                    )
                }
                _ => None,
            }
        });
    let cache_creation_cost_per_token = cache_write_rate(
        "cache_creation_input_token_cost",
        |rates| rates.cache_creation_cost_per_token,
        input,
    );
    Some(TokenRates {
        input_cost_per_token: input,
        output_cost_per_token: output,
        cache_read_cost_per_token,
        cache_creation_cost_per_token,
        cache_creation_1h_cost_per_token: cache_write_rate(
            "cache_creation_input_token_cost_above_1hr",
            |rates| rates.cache_creation_1h_cost_per_token,
            cache_creation_cost_per_token,
        ),
    })
}

fn scale_token_rates(rates: &TokenRates, multiple: f64) -> TokenRates {
    TokenRates {
        input_cost_per_token: rates.input_cost_per_token * multiple,
        output_cost_per_token: rates.output_cost_per_token * multiple,
        cache_read_cost_per_token: rates.cache_read_cost_per_token.map(|rate| rate * multiple),
        cache_creation_cost_per_token: rates.cache_creation_cost_per_token * multiple,
        cache_creation_1h_cost_per_token: rates.cache_creation_1h_cost_per_token * multiple,
    }
}

fn fast_multiplier(entry: &Map<String, Value>) -> Option<f64> {
    let specific = entry.get("provider_specific_entry")?.as_object()?;
    finite_number(specific.get("fast")).filter(|multiple| *multiple > 0.0)
}

fn read_speed_rates(entry: &Map<String, Value>, standard: &TokenRates, suffix: &str) -> SpeedRates {
    let multiple = fast_multiplier(entry);
    SpeedRates {
        standard: standard.clone(),
        fast: match multiple {
            Some(multiple) => Some(scale_token_rates(standard, multiple)),
            None => read_token_rates(entry, &format!("{suffix}_priority"), Some(standard), None),
        },
        ultrafast: read_token_rates(entry, &format!("{suffix}_ultrafast"), Some(standard), None),
    }
}

// Fields a tier omits fall back to base rates, so a priority-only tier still prices standard requests at base.
fn read_context_tiers(entry: &Map<String, Value>, base: &TokenRates) -> Vec<ContextTier> {
    let mut thresholds = BTreeSet::new();
    for key in entry.keys() {
        if let Some(captures) = context_tier_input_key().captures(key) {
            if let Some(threshold) = captures.get(1) {
                thresholds.insert(threshold.as_str().to_string());
            }
        }
    }
    let mut tiers: Vec<ContextTier> = thresholds
        .into_iter()
        .map(|threshold| {
            let suffix = format!("_above_{threshold}k_tokens");
            let standard =
                read_token_rates(entry, &suffix, Some(base), Some(base.output_cost_per_token))
                    .unwrap_or_else(|| base.clone());
            ContextTier {
                threshold_tokens: threshold.parse::<i64>().unwrap_or(0) * 1_000,
                rate: read_speed_rates(entry, &standard, &suffix),
            }
        })
        .collect();
    tiers.sort_by_key(|tier| std::cmp::Reverse(tier.threshold_tokens));
    tiers
}

/// Drops models missing input or output rates to avoid understating cost.
pub fn parse_rate_table(document: &Value) -> RateTable {
    let mut table = RateTable::new();
    let Some(object) = document.as_object() else {
        return table;
    };
    let mut alias_targets: BTreeMap<String, String> = BTreeMap::new();
    for (name, raw) in object {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let key = normalize_rate_key(name);
        if key.is_empty() {
            continue;
        }
        let Some(standard) = read_token_rates(entry, "", None, None) else {
            if let Some(target) = entry.get("alias_of").and_then(Value::as_str) {
                alias_targets.insert(key, normalize_rate_key(target));
            }
            continue;
        };
        table.insert(
            key,
            ModelRate {
                rates: read_speed_rates(entry, &standard, ""),
                context_tiers: read_context_tiers(entry, &standard),
            },
        );
    }
    let reseller_names = add_bare_names(&mut table);
    for (name, rate) in correct_reseller_names(&table, &alias_targets, &reseller_names) {
        table.insert(name, rate);
    }
    // Aliases come after priced entries so they cannot void or replace a bare name a priced entry already supplies.
    let mut aliases = Vec::new();
    for key in alias_targets.keys() {
        if table.contains_key(key) {
            continue;
        }
        if let Some(end) = alias_chain_end(&table, &alias_targets, key) {
            if let Some(rate) = table.get(&end) {
                aliases.push((key.clone(), rate.clone()));
            }
        }
    }
    for (key, rate) in aliases {
        table.insert(key, rate);
    }
    add_bare_names(&mut table);
    table
}

fn is_first_party(key: &str) -> bool {
    key.split_once('/')
        .is_some_and(|(provider, _)| FIRST_PARTY_PROVIDERS.contains(&provider))
}

fn alias_chain_end(
    table: &RateTable,
    alias_targets: &BTreeMap<String, String>,
    key: &str,
) -> Option<String> {
    let mut next = alias_targets.get(key).cloned();
    for _ in 0..=alias_targets.len() {
        let target = next?;
        if table.contains_key(&target) {
            return Some(target);
        }
        next = alias_targets.get(&target).cloned();
    }
    None
}

/// A maker's own alias_of beats the bare name a reseller's price supplied. Names whose corrections
/// depend on each other in a circle keep the reseller's price, as do names the makers disagree on,
/// so the result never depends on entry order or on unrelated entries.
fn correct_reseller_names(
    table: &RateTable,
    alias_targets: &BTreeMap<String, String>,
    reseller_names: &BTreeSet<String>,
) -> BTreeMap<String, ModelRate> {
    let mut maker_targets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for key in alias_targets.keys() {
        let name = bare_model_name(key);
        if table.contains_key(key) || !is_first_party(key) || !reseller_names.contains(name) {
            continue;
        }
        if let Some(end) = alias_chain_end(table, alias_targets, key) {
            maker_targets
                .entry(name.to_string())
                .or_default()
                .insert(end);
        }
    }

    fn reaches(
        from: &str,
        to: &str,
        seen: &mut HashSet<String>,
        maker_targets: &BTreeMap<String, BTreeSet<String>>,
    ) -> bool {
        for target in maker_targets.get(from).into_iter().flatten() {
            if target == to {
                return true;
            }
            if !seen.insert(target.clone()) {
                continue;
            }
            if reaches(target, to, seen, maker_targets) {
                return true;
            }
        }
        false
    }

    fn correct(
        name: &str,
        table: &RateTable,
        maker_targets: &BTreeMap<String, BTreeSet<String>>,
        corrections: &mut BTreeMap<String, ModelRate>,
    ) -> Option<ModelRate> {
        let Some(targets) = maker_targets.get(name) else {
            return table.get(name).cloned();
        };
        if let Some(settled) = corrections.get(name) {
            return Some(settled.clone());
        }
        let mut merged: Option<ModelRate> = None;
        let mut conflicted = false;
        for target in targets {
            let Some(rate) = correct(target, table, maker_targets, corrections) else {
                conflicted = true;
                break;
            };
            match &merged {
                None => merged = Some(rate),
                Some(existing) => match merge_alias_rate(existing, &rate) {
                    Some(combined) => merged = Some(combined),
                    None => {
                        conflicted = true;
                        break;
                    }
                },
            }
        }
        let rate = (if conflicted { None } else { merged }).or_else(|| table.get(name).cloned())?;
        corrections.insert(name.to_string(), rate.clone());
        Some(rate)
    }

    let mut corrections = BTreeMap::new();
    for name in maker_targets.keys() {
        let mut seen = HashSet::new();
        if reaches(name, name, &mut seen, &maker_targets) {
            if let Some(rate) = table.get(name) {
                corrections.insert(name.clone(), rate.clone());
            }
        }
    }
    for name in maker_targets.keys() {
        correct(name, table, &maker_targets, &mut corrections);
    }
    corrections
}

/// Returns the bare names it took from a reseller's price rather than a model maker's.
fn add_bare_names(table: &mut RateTable) -> BTreeSet<String> {
    struct Candidate {
        rate: Option<ModelRate>,
        first_party: bool,
    }
    let mut alias_candidates: BTreeMap<String, Candidate> = BTreeMap::new();
    for (key, rate) in table.iter() {
        let alias = if key.contains('/') {
            bare_model_name(key)
        } else {
            bedrock_base_model_name(key)
        };
        if alias.is_empty() || alias == key || table.contains_key(alias) {
            continue;
        }
        let first_party = is_first_party(key);
        let alias = alias.to_string();
        match alias_candidates.get_mut(&alias) {
            None => {
                alias_candidates.insert(
                    alias,
                    Candidate {
                        rate: Some(rate.clone()),
                        first_party,
                    },
                );
            }
            Some(held) => {
                if first_party && !held.first_party {
                    held.rate = Some(rate.clone());
                    held.first_party = true;
                } else if held.rate.is_some() && first_party == held.first_party {
                    held.rate = held
                        .rate
                        .take()
                        .and_then(|existing| merge_alias_rate(&existing, rate));
                }
            }
        }
    }
    let mut reseller_names = BTreeSet::new();
    for (alias, candidate) in alias_candidates {
        let Some(rate) = candidate.rate else {
            continue;
        };
        table.insert(alias.clone(), rate);
        if !candidate.first_party {
            reseller_names.insert(alias);
        }
    }
    reseller_names
}

fn same_token_rates(left: Option<&TokenRates>, right: Option<&TokenRates>) -> bool {
    left == right
}

fn same_speed_rates(left: &SpeedRates, right: &SpeedRates) -> bool {
    left.standard == right.standard
        && same_token_rates(left.fast.as_ref(), right.fast.as_ref())
        && same_token_rates(left.ultrafast.as_ref(), right.ultrafast.as_ref())
}

fn same_model_rate(left: &ModelRate, right: &ModelRate) -> bool {
    same_speed_rates(&left.rates, &right.rates)
        && left.context_tiers.len() == right.context_tiers.len()
        && left
            .context_tiers
            .iter()
            .zip(&right.context_tiers)
            .all(|(tier, other)| {
                tier.threshold_tokens == other.threshold_tokens
                    && same_speed_rates(&tier.rate, &other.rate)
            })
}

/// Whether two tables price every model, alias and speed identically, regardless of key order.
pub fn same_rate_table(left: &RateTable, right: &RateTable) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter().all(|(key, rate)| {
        right
            .get(key)
            .is_some_and(|other| same_model_rate(rate, other))
    })
}

// Alias merging compares effective cache read prices so an omitted rate matches an explicit input-rate entry while keeping savings unknown.
fn merge_token_rates(left: &TokenRates, right: &TokenRates) -> Option<TokenRates> {
    if left.input_cost_per_token != right.input_cost_per_token
        || left.output_cost_per_token != right.output_cost_per_token
        || left
            .cache_read_cost_per_token
            .unwrap_or(left.input_cost_per_token)
            != right
                .cache_read_cost_per_token
                .unwrap_or(right.input_cost_per_token)
        || left.cache_creation_cost_per_token != right.cache_creation_cost_per_token
        || left.cache_creation_1h_cost_per_token != right.cache_creation_1h_cost_per_token
    {
        return None;
    }
    Some(TokenRates {
        input_cost_per_token: left.input_cost_per_token,
        output_cost_per_token: left.output_cost_per_token,
        cache_read_cost_per_token: if left.cache_read_cost_per_token.is_none()
            || right.cache_read_cost_per_token.is_none()
        {
            None
        } else {
            left.cache_read_cost_per_token
        },
        cache_creation_cost_per_token: left.cache_creation_cost_per_token,
        cache_creation_1h_cost_per_token: left.cache_creation_1h_cost_per_token,
    })
}

// Resellers often omit speed and context tiers, so a missing tier fills from the other entry instead of conflicting.
fn merge_speed_rates(left: &SpeedRates, right: &SpeedRates) -> Option<SpeedRates> {
    let standard = merge_token_rates(&left.standard, &right.standard)?;
    let fast = match (&left.fast, &right.fast) {
        (None, right) => right.clone(),
        (left, None) => left.clone(),
        (Some(left), Some(right)) => Some(merge_token_rates(left, right)?),
    };
    let ultrafast = match (&left.ultrafast, &right.ultrafast) {
        (None, right) => right.clone(),
        (left, None) => left.clone(),
        (Some(left), Some(right)) => Some(merge_token_rates(left, right)?),
    };
    Some(SpeedRates {
        standard,
        fast,
        ultrafast,
    })
}

fn merge_context_tiers(left: &[ContextTier], right: &[ContextTier]) -> Option<Vec<ContextTier>> {
    if left.is_empty() {
        return Some(right.to_vec());
    }
    if right.is_empty() {
        return Some(left.to_vec());
    }
    if left.len() != right.len() {
        return None;
    }
    let mut merged = Vec::with_capacity(left.len());
    for (tier, other) in left.iter().zip(right) {
        if tier.threshold_tokens != other.threshold_tokens {
            return None;
        }
        merged.push(ContextTier {
            threshold_tokens: tier.threshold_tokens,
            rate: merge_speed_rates(&tier.rate, &other.rate)?,
        });
    }
    Some(merged)
}

fn merge_alias_rate(left: &ModelRate, right: &ModelRate) -> Option<ModelRate> {
    Some(ModelRate {
        rates: merge_speed_rates(&left.rates, &right.rates)?,
        context_tiers: merge_context_tiers(&left.context_tiers, &right.context_tiers)?,
    })
}

fn prompt_tokens(totals: &TurnUsage) -> f64 {
    (totals.input_tokens + totals.cache_read_tokens + totals.cache_creation_tokens) as f64
}

// A tier without the requested speed keeps the base tier's rate for that speed.
fn rates_at<'a>(
    rate: &'a ModelRate,
    speed: UsageSpeed,
    totals: &TurnUsage,
    model_calls: Option<f64>,
) -> &'a TokenRates {
    let prompt = prompt_tokens(totals) / model_calls.unwrap_or(1.0).max(1.0);
    let tier = rate
        .context_tiers
        .iter()
        .find(|tier| prompt > tier.threshold_tokens as f64)
        .map(|tier| &tier.rate);
    match speed {
        UsageSpeed::Standard => tier
            .map(|rates| &rates.standard)
            .unwrap_or(&rate.rates.standard),
        UsageSpeed::Fast => tier
            .and_then(|rates| rates.fast.as_ref())
            .or(rate.rates.fast.as_ref())
            .or_else(|| tier.map(|rates| &rates.standard))
            .unwrap_or(&rate.rates.standard),
        UsageSpeed::Ultrafast => tier
            .and_then(|rates| rates.ultrafast.as_ref())
            .or(rate.rates.ultrafast.as_ref())
            .or_else(|| tier.map(|rates| &rates.standard))
            .unwrap_or(&rate.rates.standard),
    }
}

fn normalize_rate_key(model: &str) -> String {
    model.trim().to_lowercase()
}

fn bare_model_name(key: &str) -> &str {
    match key.rfind('/') {
        Some(index) => &key[index + 1..],
        None => key,
    }
}

// Only Bedrock's base ID gives a bare alias; its regional (us., eu.) and GovCloud IDs carry markups.
fn bedrock_base_model_name(key: &str) -> &str {
    key.strip_prefix("anthropic.").unwrap_or(key)
}

// Price Claude's bracketed context variants at the base tier, the only name the rate table knows.
fn strip_variant_suffix(key: &str) -> &str {
    match key.find('[') {
        Some(index) => &key[..index],
        None => key,
    }
}

fn is_unpriceable(bare_name: &str) -> bool {
    UNPRICEABLE_MODELS.contains(&bare_name)
}

pub fn lookup_rate<'a>(table: &'a RateTable, model: &str) -> Option<&'a ModelRate> {
    let normalized = normalize_rate_key(model);
    let key = strip_variant_suffix(&normalized);
    let bare_name = bare_model_name(key);
    if bare_name.is_empty() || is_unpriceable(bare_name) {
        return None;
    }
    table.get(key)
}

/// A priceable model the table has no rate for; a newer table may list it.
pub fn is_unlisted_model(table: &RateTable, model: &str) -> bool {
    let key = normalize_rate_key(model);
    let bare_name = bare_model_name(strip_variant_suffix(&key));
    !bare_name.is_empty() && !is_unpriceable(bare_name) && lookup_rate(table, model).is_none()
}

fn record_rate<'a>(table: &'a RateTable, record: &PricedRecord) -> Option<&'a ModelRate> {
    let rate = record
        .rate_model
        .as_deref()
        .and_then(|model| lookup_rate(table, model));
    rate.or_else(|| lookup_rate(table, &record.model))
}

fn cost_by_category(record: &PricedRecord, rates: &TokenRates) -> CategoryCost {
    let totals = &record.totals;
    let one_hour = record
        .cache_creation_1h_tokens
        .min(totals.cache_creation_tokens)
        .max(0);
    CategoryCost {
        input: totals.input_tokens as f64 * rates.input_cost_per_token,
        cache_read: totals.cache_read_tokens as f64
            * rates
                .cache_read_cost_per_token
                .unwrap_or(rates.input_cost_per_token),
        cache_write: (totals.cache_creation_tokens - one_hour) as f64
            * rates.cache_creation_cost_per_token
            + one_hour as f64 * rates.cache_creation_1h_cost_per_token,
        output: totals.output_tokens as f64 * rates.output_cost_per_token,
    }
}

fn sum_categories(cost: &CategoryCost) -> f64 {
    cost.input + cost.cache_read + cost.cache_write + cost.output
}

fn record_cache_savings_usd(record: &PricedRecord, rates: &TokenRates) -> Option<f64> {
    rates.cache_read_cost_per_token.map(|cache_read| {
        record.totals.cache_read_tokens as f64 * (rates.input_cost_per_token - cache_read)
    })
}

fn unsplit(cost_usd: f64, cost_source: CostSource, savings: Option<f64>) -> PricedUsage {
    PricedUsage {
        cost_usd,
        cost_source,
        category_cost_usd: None,
        speed_premium_usd: 0.0,
        cache_savings_usd: savings,
    }
}

/// Single-pass pricing and cache-savings calculation. Reasoning tokens are already included in
/// output_tokens, so do not charge twice.
pub fn price_usage_with_cache_savings(table: &RateTable, record: &PricedRecord) -> PricedUsage {
    let reported = record
        .reported_cost_usd
        .filter(|cost| cost.is_finite() && *cost >= 0.0);
    let Some(rate) = record_rate(table, record) else {
        return match reported {
            None => unsplit(0.0, CostSource::Unpriced, None),
            Some(cost) => unsplit(cost, CostSource::ProviderReported, None),
        };
    };
    let effective_rates = rates_at(rate, record.speed, &record.totals, record.model_calls);
    let savings = record_cache_savings_usd(record, effective_rates);
    let list_cost = cost_by_category(record, effective_rates);
    let list_cost_usd = sum_categories(&list_cost);
    let premium_usd = if record.speed == UsageSpeed::Standard {
        0.0
    } else {
        list_cost_usd
            - sum_categories(&cost_by_category(
                record,
                rates_at(
                    rate,
                    UsageSpeed::Standard,
                    &record.totals,
                    record.model_calls,
                ),
            ))
    };
    let Some(reported) = reported else {
        return PricedUsage {
            cost_usd: list_cost_usd,
            cost_source: CostSource::ModelPriced,
            category_cost_usd: Some(list_cost),
            speed_premium_usd: premium_usd,
            cache_savings_usd: savings,
        };
    };
    if list_cost_usd <= 0.0 {
        return unsplit(reported, CostSource::ProviderReported, savings);
    }
    let scale = reported / list_cost_usd;
    PricedUsage {
        cost_usd: reported,
        cost_source: CostSource::ProviderReported,
        category_cost_usd: Some(CategoryCost {
            input: list_cost.input * scale,
            cache_read: list_cost.cache_read * scale,
            cache_write: list_cost.cache_write * scale,
            output: list_cost.output * scale,
        }),
        speed_premium_usd: premium_usd * scale,
        cache_savings_usd: savings,
    }
}

pub const USAGE_PRICING_FILE: &str = "usage-pricing.json";
pub const USAGE_PRICING_URL: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
pub const USAGE_PRICING_URL_ENV: &str = "BATON_USAGE_PRICING_URL";
pub const RATES_TTL_MS: u64 = 24 * 60 * 60 * 1000;
pub const RATES_REFRESH_FLOOR_MS: u64 = 60 * 1000;
const MAX_PRICING_BYTES: usize = 16 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const FAILED_FILE: &str = "usage-pricing.failed";
const REFRESH_COMMAND: &str = "usage-pricing-refresh";
const INDEX_VERSION: u32 = 1;

#[derive(serde::Serialize, serde::Deserialize)]
struct IndexHeader {
    version: u32,
    #[serde(rename = "fetchedAtMs")]
    fetched_at_ms: u64,
}

#[derive(serde::Serialize)]
struct IndexedRateRef<'a> {
    model: &'a str,
    rate: &'a ModelRate,
}

#[derive(serde::Deserialize)]
struct IndexedRate {
    model: String,
    rate: ModelRate,
}

fn cache_path(home: &Path) -> PathBuf {
    home.join(USAGE_PRICING_FILE)
}

fn failed_path(home: &Path) -> PathBuf {
    home.join(FAILED_FILE)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Reads only the header line, so a fresh cache never loads the whole table.
fn index_fetched_at(path: &Path) -> Option<u64> {
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(file).read_line(&mut line).ok()?;
    let header: IndexHeader = serde_json::from_str(line.trim_end()).ok()?;
    (header.version == INDEX_VERSION).then_some(header.fetched_at_ms)
}

fn failed_at(home: &Path) -> Option<u64> {
    std::fs::read_to_string(failed_path(home))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

fn remember_failure(home: &Path, now: u64) {
    let path = failed_path(home);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, now.to_string());
}

/// Writes the resolved table as a JSON-lines index: one header line, then one model per line.
fn write_index(path: &Path, fetched_at_ms: u64, table: &RateTable) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("json.tmp-{}", std::process::id()));
    let written = (|| {
        let mut writer = std::io::BufWriter::new(std::fs::File::create(&temporary)?);
        serde_json::to_writer(
            &mut writer,
            &IndexHeader {
                version: INDEX_VERSION,
                fetched_at_ms,
            },
        )
        .map_err(std::io::Error::other)?;
        writer.write_all(b"\n")?;
        for (model, rate) in table {
            serde_json::to_writer(&mut writer, &IndexedRateRef { model, rate })
                .map_err(std::io::Error::other)?;
            writer.write_all(b"\n")?;
        }
        writer.flush()
    })();
    match written {
        Ok(()) => std::fs::rename(&temporary, path),
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(error)
        }
    }
}

#[cfg(test)]
fn read_index(path: &Path) -> Option<(u64, RateTable)> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let header: IndexHeader = serde_json::from_str(line.trim_end()).ok()?;
    if header.version != INDEX_VERSION {
        return None;
    }
    let mut table = RateTable::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        let indexed: IndexedRate = serde_json::from_str(trimmed).ok()?;
        table.insert(indexed.model, indexed.rate);
    }
    Some((header.fetched_at_ms, table))
}

/// Scans the index for one model and parses only its line.
fn lookup_index(path: &Path, key: &str) -> Option<ModelRate> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let needle = serde_json::to_string(key).ok()?;
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if !line.contains(&needle) {
            continue;
        }
        let indexed: IndexedRate = serde_json::from_str(line.trim_end()).ok()?;
        if indexed.model == key {
            return Some(indexed.rate);
        }
    }
}

fn cache_needs_refresh(fetched_at_ms: Option<u64>, now: u64, last_failed_ms: Option<u64>) -> bool {
    if fetched_at_ms.is_some_and(|fetched| now.saturating_sub(fetched) < RATES_TTL_MS) {
        return false;
    }
    if last_failed_ms.is_some_and(|failed| now.saturating_sub(failed) < RATES_REFRESH_FLOOR_MS) {
        return false;
    }
    true
}

fn fetch_document(url: &str) -> Option<Value> {
    let url = reqwest::Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .build()
        .ok()?;
    let response = client.get(url).send().ok()?;
    if !response.status().is_success() {
        return None;
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PRICING_BYTES as u64)
    {
        return None;
    }
    let bytes = response.bytes().ok()?;
    if bytes.len() > MAX_PRICING_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn pricing_url() -> String {
    std::env::var(USAGE_PRICING_URL_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| USAGE_PRICING_URL.to_string())
}

fn refresh_with(
    home: &Path,
    url: &str,
    now: u64,
    fetch: impl FnOnce(&str) -> Option<Value>,
) -> bool {
    let path = cache_path(home);
    if !cache_needs_refresh(index_fetched_at(&path), now, failed_at(home)) {
        return false;
    }
    let Some(document) = fetch(url) else {
        remember_failure(home, now);
        return false;
    };
    let table = parse_rate_table(&document);
    if table.is_empty() || write_index(&path, now, &table).is_err() {
        remember_failure(home, now);
        return false;
    }
    let _ = std::fs::remove_file(failed_path(home));
    true
}

/// Fetches the document and rewrites the cached index when it is missing or older than a day.
pub fn refresh_if_stale(home: &Path) -> bool {
    refresh_with(home, &pricing_url(), now_ms(), fetch_document)
}

/// Refreshes the cached index in a short-lived child process so the TUI process never holds the
/// table or a parse spike in its own heap.
pub fn spawn_refresh(home: &Path) {
    static STARTED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let started = STARTED.get_or_init(|| Mutex::new(HashSet::new()));
    let key = home.to_path_buf();
    if !started
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(key.clone())
    {
        return;
    }
    if !cache_needs_refresh(
        index_fetched_at(&cache_path(&key)),
        now_ms(),
        failed_at(&key),
    ) {
        return;
    }
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("baton-usage-pricing".to_string())
        .spawn(move || {
            let _ = std::process::Command::new(executable)
                .arg(REFRESH_COMMAND)
                .env("BATON_HOME", &key)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        });
}

/// Reads only the matching index line into a one-entry table, so a finished turn never loads the
/// whole rate table.
fn priced_model_table(home: &Path, model: &str) -> Option<RateTable> {
    let normalized = normalize_rate_key(model);
    let key = strip_variant_suffix(&normalized);
    let bare_name = bare_model_name(key);
    if bare_name.is_empty() || is_unpriceable(bare_name) {
        return None;
    }
    let rate = lookup_index(&cache_path(home), key)?;
    let mut table = RateTable::new();
    table.insert(key.to_string(), rate);
    Some(table)
}

/// Prices a finished turn. A valid provider-reported cost always wins; otherwise the cached index
/// prices a listed model, and an unlisted or unpriceable model stays unpriced.
pub fn price_turn(home: &Path, model: &str, usage: &TurnUsage) -> (Option<f64>, CostSource) {
    if let Some(cost) = usage
        .cost_usd
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
    {
        return (Some(cost), CostSource::ProviderReported);
    }
    let total_tokens = usage.input_tokens
        + usage.cache_read_tokens
        + usage.cache_creation_tokens
        + usage.output_tokens;
    if total_tokens <= 0 {
        return (None, CostSource::Unpriced);
    }
    let Some(table) = priced_model_table(home, model) else {
        return (None, CostSource::Unpriced);
    };
    let record = PricedRecord {
        model: model.to_string(),
        rate_model: None,
        totals: *usage,
        cache_creation_1h_tokens: 0,
        speed: UsageSpeed::Standard,
        model_calls: None,
        reported_cost_usd: None,
    };
    let priced = price_usage_with_cache_savings(&table, &record);
    match priced.cost_source {
        CostSource::ModelPriced => (Some(priced.cost_usd), CostSource::ModelPriced),
        _ => (None, CostSource::Unpriced),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rate(input: f64, cache_read: Option<f64>) -> Value {
        let mut entry = json!({
            "input_cost_per_token": input,
            "output_cost_per_token": input * 5.0,
        });
        if let Some(cache_read) = cache_read {
            entry["cache_read_input_token_cost"] = json!(cache_read);
        }
        entry
    }

    fn totals() -> TurnUsage {
        TurnUsage {
            input_tokens: 1_000_000,
            cache_read_tokens: 1_000_000,
            cache_creation_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cost_usd: None,
        }
    }

    fn record(model: &str, reported_cost_usd: Option<f64>) -> PricedRecord {
        PricedRecord {
            model: model.to_string(),
            rate_model: None,
            totals: totals(),
            cache_creation_1h_tokens: 0,
            speed: UsageSpeed::Standard,
            model_calls: None,
            reported_cost_usd,
        }
    }

    fn record_with_speed(model: &str, speed: UsageSpeed) -> PricedRecord {
        PricedRecord {
            speed,
            ..record(model, None)
        }
    }

    fn close(left: f64, right: f64) -> bool {
        (left - right).abs() <= 1e-9 * right.abs().max(1.0)
    }

    #[test]
    fn keeps_cache_savings_unknown_when_cache_read_price_is_unpublished() {
        let unpublished = parse_rate_table(&json!({ "example-model": rate(1e-6, None) }));
        let full_price = parse_rate_table(&json!({ "example-model": rate(1e-6, Some(1e-6)) }));
        let reported =
            price_usage_with_cache_savings(&unpublished, &record("example-model", Some(2.0)));
        assert_eq!(reported.cost_usd, 2.0);
        assert_eq!(reported.cache_savings_usd, None);
        let estimated =
            price_usage_with_cache_savings(&unpublished, &record("example-model", None));
        assert_eq!(estimated.cost_usd, 8.0);
        assert_eq!(estimated.cache_savings_usd, None);
        assert_eq!(
            price_usage_with_cache_savings(&full_price, &record("example-model", None))
                .cache_savings_usd,
            Some(0.0)
        );
        assert!(!same_rate_table(&unpublished, &full_price));
    }

    #[test]
    fn merges_aliases_that_differ_only_in_whether_cache_read_price_is_published() {
        for document in [
            json!({ "provider-a/mixed": rate(1e-6, None), "provider-b/mixed": rate(1e-6, Some(1e-6)) }),
            json!({ "provider-b/mixed": rate(1e-6, Some(1e-6)), "provider-a/mixed": rate(1e-6, None) }),
        ] {
            let priced = price_usage_with_cache_savings(
                &parse_rate_table(&document),
                &record("mixed", None),
            );
            assert_eq!(priced.cost_usd, 8.0);
            assert_eq!(priced.cost_source, CostSource::ModelPriced);
            assert_eq!(priced.cache_savings_usd, None);
        }
    }

    #[test]
    fn falls_back_to_estimates_for_negative_costs_but_respects_reported_zero() {
        let table = parse_rate_table(&json!({ "example-model": rate(1e-6, None) }));
        assert_eq!(
            price_usage_with_cache_savings(&table, &record("example-model", Some(-1.0))),
            price_usage_with_cache_savings(&table, &record("example-model", None))
        );
        let unknown = price_usage_with_cache_savings(&table, &record("unknown-model", Some(-1.0)));
        assert_eq!(unknown.cost_usd, 0.0);
        assert_eq!(unknown.cost_source, CostSource::Unpriced);
        let zero = price_usage_with_cache_savings(&table, &record("example-model", Some(0.0)));
        assert_eq!(zero.cost_usd, 0.0);
        assert_eq!(zero.cost_source, CostSource::ProviderReported);
    }

    #[test]
    fn splits_cost_by_category_and_prices_the_speed_premium() {
        let table = parse_rate_table(&json!({
            "claude-opus-5-5": {
                "input_cost_per_token": 4e-6,
                "output_cost_per_token": 2e-5,
                "cache_read_input_token_cost": 4e-7,
                "cache_creation_input_token_cost": 5e-6,
                "provider_specific_entry": { "fast": 2.0 },
            },
        }));
        let fast = price_usage_with_cache_savings(
            &table,
            &record_with_speed("claude-opus-5-5", UsageSpeed::Fast),
        );
        assert!(close(fast.cost_usd, 58.8));
        assert_eq!(fast.cost_source, CostSource::ModelPriced);
        let split = fast.category_cost_usd.unwrap();
        assert!(close(split.input, 8.0));
        assert!(close(split.cache_read, 0.8));
        assert!(close(split.cache_write, 10.0));
        assert!(close(split.output, 40.0));
        assert!(close(fast.speed_premium_usd, 29.4));
        assert!(close(fast.cache_savings_usd.unwrap(), 7.2));

        let reported = price_usage_with_cache_savings(
            &table,
            &PricedRecord {
                reported_cost_usd: Some(29.4),
                ..record_with_speed("claude-opus-5-5", UsageSpeed::Fast)
            },
        );
        assert_eq!(reported.cost_usd, 29.4);
        assert_eq!(reported.cost_source, CostSource::ProviderReported);
        let split = reported.category_cost_usd.unwrap();
        assert!(close(split.input, 4.0));
        assert!(close(split.cache_read, 0.4));
        assert!(close(split.cache_write, 5.0));
        assert!(close(split.output, 20.0));
        assert!(close(reported.speed_premium_usd, 14.7));
        assert!(close(reported.cache_savings_usd.unwrap(), 7.2));

        let unknown = price_usage_with_cache_savings(
            &table,
            &PricedRecord {
                reported_cost_usd: Some(29.4),
                ..record_with_speed("unknown-model", UsageSpeed::Fast)
            },
        );
        assert_eq!(unknown.cost_usd, 29.4);
        assert!(unknown.category_cost_usd.is_none());
        assert_eq!(unknown.speed_premium_usd, 0.0);
    }

    #[test]
    fn prices_codex_priority_and_ultrafast_requests_at_their_published_tier_rates() {
        let table = parse_rate_table(&json!({
            "gpt-6-astra": {
                "input_cost_per_token": 1e-5,
                "output_cost_per_token": 5e-5,
                "cache_read_input_token_cost": 1e-6,
                "input_cost_per_token_priority": 2e-5,
                "output_cost_per_token_priority": 1e-4,
                "cache_read_input_token_cost_priority": 2e-6,
                "input_cost_per_token_ultrafast": 6e-5,
                "output_cost_per_token_ultrafast": 3e-4,
            },
            "gpt-6-sol": rate(2e-6, Some(2e-7)),
        }));
        let cost = |model: &str, speed: UsageSpeed| {
            price_usage_with_cache_savings(&table, &record_with_speed(model, speed)).cost_usd
        };
        let savings = |model: &str, speed: UsageSpeed| {
            price_usage_with_cache_savings(&table, &record_with_speed(model, speed))
                .cache_savings_usd
                .unwrap()
        };
        let standard = cost("gpt-6-astra", UsageSpeed::Standard);
        assert!(close(cost("gpt-6-astra", UsageSpeed::Fast), 2.0 * standard));
        assert!(close(
            cost("gpt-6-astra", UsageSpeed::Ultrafast),
            6.0 * standard
        ));
        assert!(close(
            savings("gpt-6-astra", UsageSpeed::Ultrafast),
            6.0 * savings("gpt-6-astra", UsageSpeed::Standard)
        ));
        assert_eq!(
            cost("gpt-6-sol", UsageSpeed::Ultrafast),
            cost("gpt-6-sol", UsageSpeed::Standard)
        );
    }

    #[test]
    fn prices_a_request_above_the_models_long_context_threshold_at_above_tier_rates() {
        let table = parse_rate_table(&json!({
            "claude-haiku-5-5": {
                "input_cost_per_token": 1e-6,
                "output_cost_per_token": 5e-6,
                "cache_read_input_token_cost": 1e-7,
                "cache_creation_input_token_cost": 1.25e-6,
                "input_cost_per_token_above_100k_tokens": 2e-6,
                "output_cost_per_token_above_100k_tokens": 7.5e-6,
                "cache_read_input_token_cost_above_100k_tokens": 2e-7,
                "cache_creation_input_token_cost_above_100k_tokens": 2.5e-6,
            },
            "gpt-6-sol": {
                "input_cost_per_token": 2e-6,
                "output_cost_per_token": 1e-5,
                "cache_read_input_token_cost": 2e-7,
                "input_cost_per_token_priority": 4e-6,
                "output_cost_per_token_priority": 2e-5,
                "cache_read_input_token_cost_priority": 4e-7,
                "input_cost_per_token_above_272k_tokens_priority": 8e-6,
                "output_cost_per_token_above_272k_tokens_priority": 3e-5,
                "cache_read_input_token_cost_above_272k_tokens_priority": 8e-7,
            },
        }));
        let long = |model: &str,
                    speed: UsageSpeed,
                    uncached: i64,
                    cache_read: i64,
                    cache_write: i64,
                    output: i64| {
            PricedRecord {
                model: model.to_string(),
                rate_model: None,
                totals: TurnUsage {
                    input_tokens: uncached,
                    output_tokens: output,
                    cache_read_tokens: cache_read,
                    cache_creation_tokens: cache_write,
                    cost_usd: None,
                },
                cache_creation_1h_tokens: 0,
                speed,
                model_calls: None,
                reported_cost_usd: None,
            }
        };
        let claude = price_usage_with_cache_savings(
            &table,
            &long(
                "claude-haiku-5-5",
                UsageSpeed::Standard,
                10_000,
                100_000,
                10_000,
                1_000,
            ),
        );
        let expected = 10_000.0 * 2e-6 + 100_000.0 * 2e-7 + 10_000.0 * 2.5e-6 + 1_000.0 * 7.5e-6;
        assert!(close(claude.cost_usd, expected));
        let codex = price_usage_with_cache_savings(
            &table,
            &long("gpt-6-sol", UsageSpeed::Fast, 20_000, 280_000, 0, 1_000),
        );
        let expected = 20_000.0 * 8e-6 + 280_000.0 * 8e-7 + 1_000.0 * 3e-5;
        assert!(close(codex.cost_usd, expected));
    }

    #[test]
    fn treats_tables_as_equal_only_when_every_key_alias_speed_cache_rate_and_tier_matches() {
        let opus = json!({
            "input_cost_per_token": 5e-6,
            "output_cost_per_token": 2.5e-5,
            "cache_read_input_token_cost": 5e-7,
            "cache_creation_input_token_cost": 6.25e-6,
            "cache_creation_input_token_cost_above_1hr": 1e-5,
            "input_cost_per_token_priority": 1e-5,
            "output_cost_per_token_priority": 5e-5,
            "input_cost_per_token_above_200k_tokens": 1e-5,
            "output_cost_per_token_above_200k_tokens": 3.75e-5,
            "input_cost_per_token_above_200k_tokens_priority": 2e-5,
            "output_cost_per_token_above_200k_tokens_priority": 7.5e-5,
        });
        let shared = rate(2e-6, Some(2e-7));
        let base = json!({
            "anthropic/claude-opus-5-5": opus,
            "vertex_ai/claude-opus-5-5": opus,
            "vertex_ai/shared-model": shared,
            "bedrock/shared-model": shared,
            "gpt-6-sol": rate(2e-6, None),
        });
        let table = parse_rate_table(&base);
        let mut reversed = serde_json::Map::new();
        for (key, value) in base.as_object().unwrap().iter().rev() {
            reversed.insert(key.clone(), value.clone());
        }
        assert!(same_rate_table(
            &table,
            &parse_rate_table(&Value::Object(reversed))
        ));

        let mut without_vertex = base.as_object().unwrap().clone();
        without_vertex.remove("vertex_ai/claude-opus-5-5");
        let mut changed_rate = base.as_object().unwrap().clone();
        changed_rate.insert("bedrock/shared-model".into(), rate(2.5e-6, Some(2e-7)));
        let mut changed_1h = base.as_object().unwrap().clone();
        let mut opus_1h = opus.as_object().unwrap().clone();
        opus_1h.insert(
            "cache_creation_input_token_cost_above_1hr".into(),
            json!(1.2e-5),
        );
        changed_1h.insert("anthropic/claude-opus-5-5".into(), Value::Object(opus_1h));
        let mut sampler = base.as_object().unwrap().clone();
        sampler.insert("gpt-6-sol".into(), rate(2e-6, Some(2e-7)));
        let mut priority = base.as_object().unwrap().clone();
        let mut opus_priority = opus.as_object().unwrap().clone();
        opus_priority.insert("output_cost_per_token_priority".into(), json!(6e-5));
        priority.insert(
            "anthropic/claude-opus-5-5".into(),
            Value::Object(opus_priority),
        );
        let mut ultrafast = base.as_object().unwrap().clone();
        let mut opus_ultrafast = opus.as_object().unwrap().clone();
        opus_ultrafast.insert("input_cost_per_token_ultrafast".into(), json!(3e-5));
        opus_ultrafast.insert("output_cost_per_token_ultrafast".into(), json!(1.5e-4));
        ultrafast.insert(
            "anthropic/claude-opus-5-5".into(),
            Value::Object(opus_ultrafast),
        );
        let mut tier_priority = base.as_object().unwrap().clone();
        let mut opus_tier = opus.as_object().unwrap().clone();
        opus_tier.insert(
            "output_cost_per_token_above_200k_tokens_priority".into(),
            json!(8e-5),
        );
        tier_priority.insert("anthropic/claude-opus-5-5".into(), Value::Object(opus_tier));
        let mut untiered = base.as_object().unwrap().clone();
        let mut opus_untiered = opus.as_object().unwrap().clone();
        opus_untiered.remove("input_cost_per_token_above_200k_tokens");
        opus_untiered.remove("output_cost_per_token_above_200k_tokens");
        opus_untiered.remove("input_cost_per_token_above_200k_tokens_priority");
        opus_untiered.remove("output_cost_per_token_above_200k_tokens_priority");
        opus_untiered.insert("input_cost_per_token_above_272k_tokens".into(), json!(1e-5));
        opus_untiered.insert(
            "output_cost_per_token_above_272k_tokens".into(),
            json!(3.75e-5),
        );
        untiered.insert(
            "anthropic/claude-opus-5-5".into(),
            Value::Object(opus_untiered),
        );

        for changed in [
            without_vertex,
            changed_rate,
            changed_1h,
            sampler,
            priority,
            ultrafast,
            tier_priority,
            untiered,
        ] {
            assert!(!same_rate_table(
                &table,
                &parse_rate_table(&Value::Object(changed))
            ));
        }
    }

    #[test]
    fn prices_a_bracketed_context_tier_variant_at_the_base_models_rate() {
        let table = parse_rate_table(&json!({ "claude-fable-5-1": rate(1e-5, Some(2.5e-7)) }));
        assert_eq!(
            lookup_rate(&table, "claude-fable-5-1[1m]"),
            lookup_rate(&table, "claude-fable-5-1")
        );
        assert!(lookup_rate(&table, "anthropic/Claude-Fable-5-1[1m]").is_none());
    }

    #[test]
    fn adds_a_bare_alias_when_every_qualified_entry_has_the_same_rate() {
        let table = parse_rate_table(&json!({
            "provider-a/example-model": rate(1.0, None),
            "provider-b/example-model": rate(1.0, None),
        }));
        assert_eq!(
            lookup_rate(&table, "example-model"),
            lookup_rate(&table, "provider-a/example-model")
        );
    }

    #[test]
    fn prices_a_name_listed_only_as_alias_of_at_its_targets_rate() {
        let table = parse_rate_table(&json!({
            "gemini/gemini-4-helium": { "alias_of": "gemini/gemini-helium" },
            "gemini/gemini-helium": rate(1.5e-6, Some(1.5e-7)),
        }));
        let target = lookup_rate(&table, "gemini/gemini-helium");
        assert!(target.is_some());
        assert_eq!(lookup_rate(&table, "gemini/gemini-4-helium"), target);
        assert_eq!(lookup_rate(&table, "gemini-4-helium"), target);
    }

    #[test]
    fn leaves_a_bare_name_unpriced_when_an_alias_points_at_one_of_its_conflicting_entries() {
        let table = parse_rate_table(&json!({
            "provider-a/example-model": rate(1.0, None),
            "provider-b/example-model": rate(2.0, None),
            "provider-c/example-model": { "alias_of": "provider-a/example-model" },
        }));
        assert_eq!(
            lookup_rate(&table, "provider-c/example-model"),
            lookup_rate(&table, "provider-a/example-model")
        );
        assert!(lookup_rate(&table, "example-model").is_none());
    }

    #[test]
    fn keeps_a_priced_entrys_bare_name_when_aliases_of_it_point_at_other_prices() {
        let table = parse_rate_table(&json!({
            "fireworks_ai/routers/kimi-latest": rate(2e-6, None),
            "azure_ai/kimi-latest": { "alias_of": "azure_ai/kimi-k3" },
            "azure_ai/kimi-k3": rate(3e-6, None),
            "together_ai/kimi-latest": { "alias_of": "together_ai/kimi-k3" },
            "together_ai/kimi-k3": rate(4e-6, None),
        }));
        assert_eq!(
            lookup_rate(&table, "kimi-latest"),
            lookup_rate(&table, "fireworks_ai/routers/kimi-latest")
        );
        assert_eq!(
            lookup_rate(&table, "azure_ai/kimi-latest"),
            lookup_rate(&table, "azure_ai/kimi-k3")
        );
    }

    #[test]
    fn prices_a_bare_name_at_the_makers_alias_of_rate_over_a_resellers_price() {
        for document in [
            json!({
                "fireworks_ai/routers/kimi-latest": rate(2e-6, Some(2e-7)),
                "moonshot/kimi-latest": { "alias_of": "moonshot/kimi-k3" },
                "moonshot/kimi-k3": rate(3e-6, Some(3e-7)),
                "short": { "alias_of": "kimi-latest" },
                "moonshot/direct-model": rate(5e-6, None),
                "zai/direct-model": { "alias_of": "moonshot/kimi-k3" },
            }),
            json!({
                "moonshot/kimi-latest": { "alias_of": "moonshot/kimi-k3" },
                "moonshot/kimi-k3": rate(3e-6, Some(3e-7)),
                "short": { "alias_of": "kimi-latest" },
                "moonshot/direct-model": rate(5e-6, None),
                "zai/direct-model": { "alias_of": "moonshot/kimi-k3" },
                "fireworks_ai/routers/kimi-latest": rate(2e-6, Some(2e-7)),
            }),
        ] {
            let table = parse_rate_table(&document);
            let maker = lookup_rate(&table, "moonshot/kimi-k3");
            assert_eq!(lookup_rate(&table, "kimi-latest"), maker);
            assert_eq!(lookup_rate(&table, "short"), maker);
            assert_eq!(
                lookup_rate(&table, "direct-model")
                    .unwrap()
                    .rates
                    .standard
                    .input_cost_per_token,
                5e-6
            );
        }

        let disagreeing = parse_rate_table(&json!({
            "fireworks_ai/kimi-latest": rate(5e-6, None),
            "fireworks_ai/kimi-k3": rate(2e-6, None),
            "moonshot/kimi-v3": rate(3e-6, None),
            "moonshot/kimi-k3": { "alias_of": "moonshot/kimi-v3" },
            "moonshot/kimi-latest": { "alias_of": "kimi-k3" },
            "zai/kimi-latest": { "alias_of": "fireworks_ai/kimi-k3" },
            "short": { "alias_of": "kimi-latest" },
        }));
        assert_eq!(
            lookup_rate(&disagreeing, "kimi-k3")
                .unwrap()
                .rates
                .standard
                .input_cost_per_token,
            3e-6
        );
        assert_eq!(
            lookup_rate(&disagreeing, "kimi-latest")
                .unwrap()
                .rates
                .standard
                .input_cost_per_token,
            5e-6
        );
        assert_eq!(
            lookup_rate(&disagreeing, "short")
                .unwrap()
                .rates
                .standard
                .input_cost_per_token,
            5e-6
        );

        let circular = json!({
            "fireworks_ai/kimi-latest": rate(5e-6, None),
            "fireworks_ai/kimi-k3": rate(2e-6, None),
            "moonshot/kimi-k3": { "alias_of": "kimi-latest" },
            "moonshot/kimi-latest": { "alias_of": "kimi-k3" },
            "zai/kimi-latest": { "alias_of": "fireworks_ai/kimi-k3" },
            "short": { "alias_of": "kimi-latest" },
        });
        for document in [circular.clone(), {
            let mut with_unrelated = circular.as_object().unwrap().clone();
            with_unrelated.insert("reseller/unrelated".into(), rate(7e-6, None));
            Value::Object(with_unrelated)
        }] {
            let table = parse_rate_table(&document);
            assert_eq!(
                lookup_rate(&table, "kimi-latest")
                    .unwrap()
                    .rates
                    .standard
                    .input_cost_per_token,
                5e-6
            );
            assert_eq!(
                lookup_rate(&table, "kimi-k3")
                    .unwrap()
                    .rates
                    .standard
                    .input_cost_per_token,
                2e-6
            );
            assert_eq!(
                lookup_rate(&table, "short")
                    .unwrap()
                    .rates
                    .standard
                    .input_cost_per_token,
                5e-6
            );
        }
    }

    #[test]
    fn prices_a_bare_name_at_the_model_makers_rate_when_a_reseller_marks_it_up() {
        for document in [
            json!({
                "kyma/gemini-4-argon": rate(5.4e-6, None),
                "gemini/gemini-4-argon": rate(2e-6, Some(1e-7)),
                "vertex_ai/gemini-4-argon": rate(2e-6, Some(1e-7)),
            }),
            json!({
                "gemini/gemini-4-argon": rate(2e-6, Some(1e-7)),
                "vertex_ai/gemini-4-argon": rate(2e-6, Some(1e-7)),
                "kyma/gemini-4-argon": rate(5.4e-6, None),
            }),
        ] {
            let table = parse_rate_table(&document);
            assert_eq!(
                lookup_rate(&table, "gemini-4-argon"),
                lookup_rate(&table, "gemini/gemini-4-argon")
            );
        }
    }

    #[test]
    fn prices_zai_moonshot_and_minimax_bare_names_at_the_makers_rate_when_resellers_disagree() {
        let entry = |resellers_first: bool| {
            let mut map = serde_json::Map::new();
            let resellers = vec![
                ("kyma/glm-5.3", rate(1.178e-6, None)),
                ("together_ai/zai-org/GLM-5.3", rate(1.26e-6, None)),
                ("kyma/kimi-k3.1-pro", rate(2.7e-6, None)),
                ("azure_ai/kimi-k3.1-pro", rate(2.3e-6, None)),
                ("kyma/minimax-m3.1-flash", rate(2.025e-7, None)),
                ("refuseless/minimax-m3.1-flash", rate(5e-8, None)),
            ];
            let makers = vec![
                ("zai/glm-5.3", rate(1.4e-6, None)),
                ("moonshot/kimi-k3.1-pro", rate(2e-6, None)),
                ("minimax/MiniMax-M3.1-Flash", rate(1.5e-7, None)),
            ];
            let ordered: Vec<(&str, Value)> = if resellers_first {
                resellers.into_iter().chain(makers).collect()
            } else {
                makers.into_iter().chain(resellers).collect()
            };
            for (key, value) in ordered {
                map.insert(key.to_string(), value);
            }
            Value::Object(map)
        };
        for document in [entry(true), entry(false)] {
            let table = parse_rate_table(&document);
            assert_eq!(
                lookup_rate(&table, "glm-5.3"),
                lookup_rate(&table, "zai/glm-5.3")
            );
            assert_eq!(
                lookup_rate(&table, "kimi-k3.1-pro"),
                lookup_rate(&table, "moonshot/kimi-k3.1-pro")
            );
            assert_eq!(
                lookup_rate(&table, "minimax-m3.1-flash"),
                lookup_rate(&table, "minimax/MiniMax-M3.1-Flash")
            );
        }
    }

    #[test]
    fn price_turn_keeps_provider_reported_cost_and_prices_a_listed_model_from_the_cache() {
        let home = tempfile::tempdir().unwrap();
        let document = json!({
            "openai/gpt-6.3-astra": {
                "input_cost_per_token": 1e-5,
                "output_cost_per_token": 5e-5,
                "cache_read_input_token_cost": 1e-6,
            },
            "kyma/gpt-6.3-astra": {
                "input_cost_per_token": 5e-5,
                "output_cost_per_token": 2.5e-4,
            },
        });
        write_index(
            &cache_path(home.path()),
            now_ms(),
            &parse_rate_table(&document),
        )
        .unwrap();

        let usage = TurnUsage {
            input_tokens: 1_000,
            output_tokens: 300,
            cache_read_tokens: 5_000,
            cache_creation_tokens: 0,
            cost_usd: None,
        };
        let (cost, source) = price_turn(home.path(), "gpt-6.3-astra", &usage);
        assert_eq!(source, CostSource::ModelPriced);
        assert!(close(cost.unwrap(), 0.03));

        let reported = TurnUsage {
            cost_usd: Some(7.25),
            ..usage
        };
        assert_eq!(
            price_turn(home.path(), "gpt-6.3-astra", &reported),
            (Some(7.25), CostSource::ProviderReported)
        );
        let unknown = TurnUsage {
            input_tokens: 1_000,
            ..TurnUsage::default()
        };
        assert_eq!(
            price_turn(home.path(), "unknown-model", &unknown),
            (None, CostSource::Unpriced)
        );
        assert_eq!(
            price_turn(home.path(), "opus", &usage),
            (None, CostSource::Unpriced)
        );
        assert!(is_unlisted_model(
            &parse_rate_table(&document),
            "unknown-model"
        ));
        assert!(!is_unlisted_model(
            &parse_rate_table(&document),
            "gpt-6.3-astra"
        ));
    }

    #[test]
    fn cache_ttl_and_refresh_floor_skip_fetches_and_failures_keep_the_stale_table() {
        assert!(!cache_needs_refresh(
            Some(1_000),
            1_000 + RATES_TTL_MS - 1,
            None
        ));
        assert!(cache_needs_refresh(Some(1_000), 1_000 + RATES_TTL_MS, None));
        assert!(cache_needs_refresh(None, 1_000, None));
        assert!(!cache_needs_refresh(
            Some(1_000),
            1_000 + RATES_TTL_MS,
            Some(1_000 + RATES_TTL_MS - RATES_REFRESH_FLOOR_MS + 1)
        ));
        assert!(cache_needs_refresh(
            Some(1_000),
            1_000 + RATES_TTL_MS,
            Some(1_000 + RATES_TTL_MS - RATES_REFRESH_FLOOR_MS)
        ));

        let home = tempfile::tempdir().unwrap();
        let document = json!({
            "openai/example-model": rate(1e-5, Some(1e-6)),
        });
        let fetched_at = 1_000_000;
        assert!(refresh_with(
            home.path(),
            "http://unused",
            fetched_at,
            |_| { Some(document.clone()) }
        ));
        assert_eq!(index_fetched_at(&cache_path(home.path())), Some(fetched_at));

        let mut fetched = false;
        assert!(!refresh_with(
            home.path(),
            "http://unused",
            fetched_at + RATES_TTL_MS - 1,
            |_| {
                fetched = true;
                None
            }
        ));
        assert!(!fetched);

        let stale_now = fetched_at + RATES_TTL_MS;
        assert!(!refresh_with(
            home.path(),
            "http://unused",
            stale_now,
            |_| None
        ));
        let (_, table) = read_index(&cache_path(home.path())).unwrap();
        assert!(lookup_rate(&table, "example-model").is_some());

        let mut refetch = false;
        assert!(!refresh_with(
            home.path(),
            "http://unused",
            stale_now + RATES_REFRESH_FLOOR_MS - 1,
            |_| {
                refetch = true;
                None
            }
        ));
        assert!(!refetch);
        assert!(refresh_with(
            home.path(),
            "http://unused",
            stale_now + RATES_REFRESH_FLOOR_MS,
            |_| Some(document.clone())
        ));
        assert_eq!(
            index_fetched_at(&cache_path(home.path())),
            Some(stale_now + RATES_REFRESH_FLOOR_MS)
        );
    }

    #[test]
    fn index_round_trip_keeps_every_rate_tier_and_speed() {
        let home = tempfile::tempdir().unwrap();
        let document = json!({
            "openai/gpt-6.3-astra": {
                "input_cost_per_token": 1e-5,
                "output_cost_per_token": 5e-5,
                "cache_read_input_token_cost": 1e-6,
                "cache_creation_input_token_cost": 1.25e-5,
                "cache_creation_input_token_cost_above_1hr": 2e-5,
                "provider_specific_entry": {"fast": 2.0},
                "input_cost_per_token_above_200k_tokens": 2e-5,
                "output_cost_per_token_above_200k_tokens": 1e-4,
                "cache_read_input_token_cost_above_200k_tokens": 2e-6,
            },
            "openai/gpt-6.3-astra_priority": {
                "input_cost_per_token": 2e-5,
                "output_cost_per_token": 1e-4,
            },
            "kyma/gpt-6.3-astra": {
                "input_cost_per_token": 5e-5,
                "output_cost_per_token": 2.5e-4,
            },
            "zz/only-ultrafast_ultrafast": {
                "input_cost_per_token": 3e-5,
                "output_cost_per_token": 1.5e-4,
            },
        });
        let table = parse_rate_table(&document);
        let path = cache_path(home.path());
        write_index(&path, 42, &table).unwrap();

        let (fetched_at, restored) = read_index(&path).unwrap();
        assert_eq!(fetched_at, 42);
        assert!(same_rate_table(&table, &restored));
        assert_eq!(index_fetched_at(&path), Some(42));
    }

    #[test]
    fn lookup_index_reads_only_the_matching_model() {
        let home = tempfile::tempdir().unwrap();
        let document = json!({
            "openai/gpt-6.3-astra": {
                "input_cost_per_token": 1e-5,
                "output_cost_per_token": 5e-5,
                "cache_read_input_token_cost": 1e-6,
            },
            "openai/gpt-6.3-astra-mini": {
                "input_cost_per_token": 3e-6,
                "output_cost_per_token": 1.5e-5,
            },
        });
        let path = cache_path(home.path());
        write_index(&path, 42, &parse_rate_table(&document)).unwrap();

        let astra = lookup_index(&path, "openai/gpt-6.3-astra").unwrap();
        assert!(close(astra.rates.standard.input_cost_per_token, 1e-5));
        let mini = lookup_index(&path, "openai/gpt-6.3-astra-mini").unwrap();
        assert!(close(mini.rates.standard.input_cost_per_token, 3e-6));
        assert!(lookup_index(&path, "openai/gpt-6.3").is_none());
        assert!(lookup_index(&path, "unknown").is_none());

        let usage = TurnUsage {
            input_tokens: 1_000,
            output_tokens: 300,
            cache_read_tokens: 5_000,
            cache_creation_tokens: 0,
            cost_usd: None,
        };
        assert_eq!(
            price_turn(home.path(), "gpt-6.3-astra", &usage),
            (Some(0.03), CostSource::ModelPriced)
        );
        assert_eq!(
            price_turn(home.path(), "gpt-6.3", &usage),
            (None, CostSource::Unpriced)
        );
    }
}
