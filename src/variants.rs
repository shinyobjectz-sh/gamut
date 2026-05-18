//! N-variant generation per shot — roll K candidates, judge, keep the winner.
//!
//! The community pattern around mid-2026 SOTA t2i/i2v workflows is to roll
//! K candidates per shot and pick the best one; one-shot picks are too
//! noisy. This module provides the seed-enumeration + parallel-orchestration
//! + selection-policy infrastructure. The single-dim VLM scorer wired below
//! is the May-2026 baseline; the follow-up `wb-kwac` (VISTA pairwise
//! tournament) swaps in multi-dim pairwise judging behind the same
//! `--select` surface.
//!
//! ## Layering
//!
//! Sits ABOVE the existing `RefConditionedImgGen` / `Txt2VidGen` /
//! `Img2VidGen` traits — those signatures are unchanged. Variant
//! orchestration calls the per-seed gen N times via the same trait and
//! aggregates the outcomes.
//!
//! ## Parallelism
//!
//! Uses `std::thread::scope` over `Send + Sync` adapter clones — no tokio,
//! no rayon, no new deps. Each adapter call is a blocking `ureq` POST, so
//! N threads × ~one-RPC each is the right granularity. Cache hits collapse
//! to ~ms each.
//!
//! ## Cost gating
//!
//! `--max-cost` continues to apply per-call. `--max-variants-cost` (when
//! set) is the aggregate ceiling across all N variants; the check runs
//! before any network call.

use serde::{Deserialize, Serialize};

/// Hard ceiling — the spec says "default 1, max 8". Beyond this is silly
/// (N × cost grows linearly, marginal quality gain saturates by 4-6).
pub const MAX_VARIANTS: u32 = 8;

/// Selection policy — how to pick the winner from N variant outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SelectPolicy {
    /// Production default — VLM-grade each variant against the brief's
    /// criteria, pick the highest pass-rate. Tie-break by first-by-seed.
    MaxVlm,
    /// Debug / mock — take variant 0.
    First,
    /// User-driven — emit all N + a manifest; the agent chooses
    /// interactively. The "winner" field is left as `None`.
    User,
    /// Debug only — pick whichever cached fastest. Tie-break by
    /// first-by-seed.
    Cheapest,
}

impl SelectPolicy {
    /// Parse from the CLI flag value.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "max-vlm" => Ok(Self::MaxVlm),
            "first" => Ok(Self::First),
            "user" => Ok(Self::User),
            "cheapest" => Ok(Self::Cheapest),
            other => Err(format!(
                "unknown --select '{other}', want one of: max-vlm | first | user | cheapest"
            )),
        }
    }
}

/// Enumerate the seeds used for the N variants. Returns `[base, base+1,
/// ..., base+n-1]`. When `base` is `None`, defaults to `0` so the cache
/// key is reproducible across re-runs.
pub fn enumerate_seeds(base: Option<u64>, n: u32) -> Vec<u64> {
    let start = base.unwrap_or(0);
    (0..n as u64).map(|i| start.wrapping_add(i)).collect()
}

/// Per-variant outcome record. Successful gens carry a serialized response
/// payload + cost; errored gens carry the error string so the manifest
/// still records the seed that failed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariantRecord<R> {
    /// Variant index, `0..N`.
    pub index: u32,
    /// Seed used for this variant.
    pub seed: u64,
    /// Successful response, when the gen completed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<R>,
    /// Provider id (when known).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Request hash (cache key).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_hash: Option<String>,
    /// True iff the response came from cache.
    pub cached: bool,
    /// Cost estimate at request time. Cache hits report `0.0`.
    pub cost_estimate_usd: f32,
    /// Wall-clock elapsed ms for this variant — used by `cheapest`.
    pub elapsed_ms: u64,
    /// VLM pass count for `max-vlm`. `None` when the policy didn't run
    /// VLM (debug policies / clip variants when VLM isn't wired).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vlm_pass_count: Option<u32>,
    /// VLM total criteria count — denominator for the pass rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vlm_total: Option<u32>,
    /// Error string when the gen failed. Mutually exclusive with
    /// `response`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl<R> VariantRecord<R> {
    /// True when the gen call completed and we have a payload.
    pub fn is_success(&self) -> bool {
        self.response.is_some()
    }
}

/// Aggregate manifest emitted by every variant run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariantManifest<R> {
    /// Selection policy used.
    pub select: SelectPolicy,
    /// Number of variants requested.
    pub requested: u32,
    /// Number of variants that produced a response.
    pub succeeded: u32,
    /// Aggregate cost estimate across all variants, USD.
    pub total_cost_usd: f32,
    /// Per-variant records in seed order.
    pub variants: Vec<VariantRecord<R>>,
    /// Winner's `index` in `variants`. `None` when no variant succeeded
    /// or policy is `user`.
    pub winner: Option<u32>,
    /// Why the winner was picked — human-readable note for the agent.
    pub winner_reason: String,
}

/// Cost-gate result.
#[derive(Debug, Clone)]
pub enum CostGate {
    /// Cleared the gate — proceed.
    Pass {
        /// Aggregate estimate in USD.
        estimated_usd: f32,
    },
    /// Estimate exceeds the aggregate ceiling.
    Block {
        /// Aggregate estimate in USD.
        estimated_usd: f32,
        /// Ceiling that was breached, USD.
        ceiling_usd: f32,
    },
}

/// Check the aggregate cost ceiling. Returns `Block` when `per_variant ×
/// n` exceeds `max_variants_cost` (when set), `Pass` otherwise. The
/// per-call `--max-cost` budget continues to apply inside each gen
/// adapter — this is the additional aggregate ceiling on top.
pub fn check_aggregate_cost(
    per_variant_usd: f32,
    n: u32,
    max_variants_cost: Option<f32>,
) -> CostGate {
    let estimated = per_variant_usd * n as f32;
    match max_variants_cost {
        Some(ceiling) if estimated > ceiling => CostGate::Block {
            estimated_usd: estimated,
            ceiling_usd: ceiling,
        },
        _ => CostGate::Pass {
            estimated_usd: estimated,
        },
    }
}

/// Pick the winner index given the policy + records. Returns `None` when
/// no variant succeeded, or the policy is `User`.
pub fn select_winner<R>(
    policy: SelectPolicy,
    variants: &[VariantRecord<R>],
) -> Option<u32> {
    let successes: Vec<&VariantRecord<R>> =
        variants.iter().filter(|v| v.is_success()).collect();
    if successes.is_empty() {
        return None;
    }
    match policy {
        SelectPolicy::User => None,
        SelectPolicy::First => Some(successes[0].index),
        SelectPolicy::Cheapest => {
            let mut best = successes[0];
            for v in successes.iter().skip(1) {
                if v.elapsed_ms < best.elapsed_ms
                    || (v.elapsed_ms == best.elapsed_ms && v.seed < best.seed)
                {
                    best = v;
                }
            }
            Some(best.index)
        }
        SelectPolicy::MaxVlm => {
            // Highest VLM pass count wins; tie-break by first-by-seed.
            // Variants without VLM data score as 0 (still beats true
            // failures, since failures aren't in `successes`).
            let scored: Vec<(&VariantRecord<R>, u32)> = successes
                .iter()
                .map(|v| (*v, v.vlm_pass_count.unwrap_or(0)))
                .collect();
            let max_score = scored.iter().map(|(_, s)| *s).max().unwrap_or(0);
            let mut tied: Vec<&VariantRecord<R>> = scored
                .iter()
                .filter(|(_, s)| *s == max_score)
                .map(|(v, _)| *v)
                .collect();
            tied.sort_by_key(|v| v.seed);
            Some(tied[0].index)
        }
    }
}

/// Default verification criteria when the shot didn't supply its own.
/// Drives `max-vlm` for `scene-still` and `shot still` without forcing
/// callers to author a brief upfront.
pub fn default_criteria(subject: Option<&str>) -> Vec<String> {
    let subj = subject.unwrap_or("the intended subject");
    vec![
        format!("the subject is clearly {subj}"),
        "no baked-in text or watermarks".into(),
        "no extra limbs or duplicated body parts".into(),
        "the image is in focus".into(),
    ]
}

/// Format the pre-call line every variant verb prints.
pub fn estimate_line(n: u32, per_call_usd: f32) -> String {
    format!(
        "variants={n} estimated cost = ${:.4} ({n} × ${:.4})",
        per_call_usd * n as f32,
        per_call_usd
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(index: u32, seed: u64, success: bool) -> VariantRecord<&'static str> {
        VariantRecord {
            index,
            seed,
            response: if success { Some("ok") } else { None },
            provider: None,
            request_hash: None,
            cached: false,
            cost_estimate_usd: 0.04,
            elapsed_ms: 0,
            vlm_pass_count: None,
            vlm_total: None,
            error: if success { None } else { Some("oops".into()) },
        }
    }

    #[test]
    fn enumerate_seeds_returns_n_distinct() {
        let s = enumerate_seeds(Some(100), 3);
        assert_eq!(s, vec![100, 101, 102]);
        let s2 = enumerate_seeds(None, 4);
        assert_eq!(s2, vec![0, 1, 2, 3]);
    }

    #[test]
    fn enumerate_seeds_zero_n_is_empty() {
        assert!(enumerate_seeds(Some(7), 0).is_empty());
    }

    #[test]
    fn parse_policy_round_trip() {
        assert_eq!(SelectPolicy::parse("max-vlm").unwrap(), SelectPolicy::MaxVlm);
        assert_eq!(SelectPolicy::parse("first").unwrap(), SelectPolicy::First);
        assert_eq!(SelectPolicy::parse("user").unwrap(), SelectPolicy::User);
        assert_eq!(
            SelectPolicy::parse("cheapest").unwrap(),
            SelectPolicy::Cheapest
        );
        assert!(SelectPolicy::parse("bogus").is_err());
    }

    #[test]
    fn first_policy_picks_index_zero() {
        let v = vec![rec(0, 100, true), rec(1, 101, true), rec(2, 102, true)];
        assert_eq!(select_winner(SelectPolicy::First, &v), Some(0));
    }

    #[test]
    fn first_policy_skips_failures() {
        let v = vec![rec(0, 100, false), rec(1, 101, true), rec(2, 102, true)];
        assert_eq!(select_winner(SelectPolicy::First, &v), Some(1));
    }

    #[test]
    fn user_policy_leaves_winner_blank() {
        let v = vec![rec(0, 100, true), rec(1, 101, true)];
        assert!(select_winner(SelectPolicy::User, &v).is_none());
    }

    #[test]
    fn max_vlm_picks_highest_pass_count() {
        let mut a = rec(0, 100, true);
        a.vlm_pass_count = Some(2);
        a.vlm_total = Some(4);
        let mut b = rec(1, 101, true);
        b.vlm_pass_count = Some(4);
        b.vlm_total = Some(4);
        let mut c = rec(2, 102, true);
        c.vlm_pass_count = Some(3);
        c.vlm_total = Some(4);
        let v = vec![a, b, c];
        assert_eq!(select_winner(SelectPolicy::MaxVlm, &v), Some(1));
    }

    #[test]
    fn max_vlm_tie_break_by_seed() {
        let mut a = rec(0, 200, true);
        a.vlm_pass_count = Some(3);
        a.vlm_total = Some(4);
        let mut b = rec(1, 100, true);
        b.vlm_pass_count = Some(3);
        b.vlm_total = Some(4);
        let mut c = rec(2, 150, true);
        c.vlm_pass_count = Some(3);
        c.vlm_total = Some(4);
        let v = vec![a, b, c];
        // Lowest seed wins on tie.
        assert_eq!(select_winner(SelectPolicy::MaxVlm, &v), Some(1));
    }

    #[test]
    fn max_vlm_with_one_error_picks_from_successes() {
        let a = rec(0, 100, false);
        let mut b = rec(1, 101, true);
        b.vlm_pass_count = Some(2);
        let mut c = rec(2, 102, true);
        c.vlm_pass_count = Some(4);
        let v = vec![a, b, c];
        assert_eq!(select_winner(SelectPolicy::MaxVlm, &v), Some(2));
    }

    #[test]
    fn cheapest_picks_fastest_elapsed() {
        let mut a = rec(0, 100, true);
        a.elapsed_ms = 1200;
        let mut b = rec(1, 101, true);
        b.elapsed_ms = 800;
        let mut c = rec(2, 102, true);
        c.elapsed_ms = 1500;
        let v = vec![a, b, c];
        assert_eq!(select_winner(SelectPolicy::Cheapest, &v), Some(1));
    }

    #[test]
    fn select_winner_none_when_all_failed() {
        let v = vec![rec(0, 100, false), rec(1, 101, false)];
        assert!(select_winner(SelectPolicy::MaxVlm, &v).is_none());
        assert!(select_winner(SelectPolicy::First, &v).is_none());
        assert!(select_winner(SelectPolicy::Cheapest, &v).is_none());
    }

    #[test]
    fn cost_gate_passes_under_ceiling() {
        match check_aggregate_cost(0.04, 3, Some(0.20)) {
            CostGate::Pass { estimated_usd } => {
                assert!((estimated_usd - 0.12).abs() < 1e-6);
            }
            CostGate::Block { .. } => panic!("should pass"),
        }
    }

    #[test]
    fn cost_gate_blocks_over_ceiling() {
        // variants=3 × $0.05 = $0.15 > $0.10
        match check_aggregate_cost(0.05, 3, Some(0.10)) {
            CostGate::Block {
                estimated_usd,
                ceiling_usd,
            } => {
                assert!((estimated_usd - 0.15).abs() < 1e-6);
                assert!((ceiling_usd - 0.10).abs() < 1e-6);
            }
            CostGate::Pass { .. } => panic!("should block"),
        }
    }

    #[test]
    fn cost_gate_no_ceiling_always_passes() {
        match check_aggregate_cost(1000.0, 8, None) {
            CostGate::Pass { .. } => {}
            CostGate::Block { .. } => panic!("no ceiling = no block"),
        }
    }

    #[test]
    fn default_criteria_subs_in_subject() {
        let c = default_criteria(Some("the green Porsche 911"));
        assert!(c[0].contains("green Porsche"));
        assert_eq!(c.len(), 4);
    }

    #[test]
    fn default_criteria_handles_missing_subject() {
        let c = default_criteria(None);
        assert!(c[0].contains("intended subject"));
    }

    #[test]
    fn estimate_line_format() {
        let line = estimate_line(3, 0.04);
        assert!(line.contains("variants=3"));
        assert!(line.contains("$0.1200"));
        assert!(line.contains("$0.0400"));
    }
}
