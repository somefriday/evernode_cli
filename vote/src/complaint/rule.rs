//! TON's rule for a validator that makes too few blocks, as its lite-client applies it (`checkload`,
//! `create_prob` and `shard_create_prob` in `lite-client.cpp`). A validator is held to 90% of its share of
//! the blocks made, and judged only when so few would come by chance rarely: under 0.5% is moderate, under
//! 0.001% severe.
//!
//! - A validator of the masterchain, one of the set's first `main`, is judged by its masterchain blocks.
//!   Its share is the masterchain's blocks divided by `main`.
//! - Any other is judged by its shardchain blocks. ever-node gives each shard a group of
//!   `shard_validators_num` validators (param 28), drawn by weight. Its share is its chance to be in a
//!   group, times the shardchain blocks, divided by the group's size.

use std::f64::consts::PI;

use tycho_types::models::CatchainConfig;

use crate::config::ValidatorSet;

const SEVERE: f64 = 0.00001;
const MODERATE: f64 = 0.005;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Estimate {
    Severe,
    Moderate,
    Fine,
}

/// What TON's rule needs to know of one validator, besides its counts.
#[derive(Debug)]
pub struct Place {
    /// its share of the masterchain's blocks: 1/`main` for a validator of the masterchain, else 0
    pub mc_share: f64,
    /// its share of the shardchains' blocks: its chance to be in a shard's group, over the group's size
    pub shard_share: f64,
    /// how many shardchain blocks one stay in a group yields, as TON's rule estimates it
    /// (`shard_validators_lifetime / 3 / shard_validators_num`)
    pub chunk: f64,
}

/// A validator's counts, judged.
#[derive(Debug)]
pub struct Judged {
    pub mc_expected: f64,
    pub shard_expected: f64,
    /// judged by its masterchain blocks, else by its shardchain blocks
    pub by_masterchain: bool,
    /// the chance of making as few blocks or fewer, on the chain it is judged by, with 90% of its share
    /// expected
    pub chance: f64,
    pub estimate: Estimate,
}

impl Place {
    /// The validator at `at` in `set`'s list.
    pub fn of(set: &ValidatorSet, at: usize, cc: &CatchainConfig) -> Self {
        let main = (set.main as usize).min(set.list.len());
        // ever-node draws the groups from the whole set; with `isolate_mc_validators`, from those after the
        // masterchain's
        let skip = if cc.isolate_mc_validators { main } else { 0 };
        let pool: Vec<u64> = set.list[skip..].iter().map(|v| v.weight).collect();
        let group = (cc.shard_validators_num as usize).min(pool.len());
        let shard_share = if at < skip || group == 0 { 0.0 } else { share(&pool, group, at - skip) / group as f64 };
        Place {
            mc_share: if at < main { 1.0 / main as f64 } else { 0.0 },
            shard_share,
            chunk: cc.shard_validators_lifetime as f64 / 3.0 / group.max(1) as f64,
        }
    }

    pub fn judge(&self, mc_made: u32, mc_total: u32, shard_made: u32, shard_total: u32) -> Judged {
        judged(self.mc_share > 0.0, (mc_made, self.mc_share * mc_total as f64), (shard_made, self.shard_share * shard_total as f64), self.chunk)
    }
}

/// Counts against what was expected, judged: by the masterchain's blocks if `by_masterchain`, else by the
/// shardchains', whose blocks come in `chunk`s. Sums over several rounds are judged the same way.
pub fn judged(by_masterchain: bool, (mc_made, mc_expected): (u32, f64), (shard_made, shard_expected): (u32, f64), chunk: f64) -> Judged {
    let chance = if by_masterchain {
        create_prob(mc_made, 0.9 * mc_expected)
    } else {
        shard_create_prob(shard_made, 0.9 * shard_expected, chunk)
    };
    let estimate = match chance {
        c if c < SEVERE => Estimate::Severe,
        c if c < MODERATE => Estimate::Moderate,
        _ => Estimate::Fine,
    };
    Judged { mc_expected, shard_expected, by_masterchain, chance, estimate }
}

/// The chance of making `x` blocks or fewer when `y` are expected: Poisson up to 20 blocks, normal above.
pub fn create_prob(x: u32, y: f64) -> f64 {
    if y < 0.0 || x as f64 >= y {
        return 0.5;
    }
    if x <= 20 {
        // from the largest term, the last as x < y, through its logarithm: over a long interval e^(−y) alone is
        // below the smallest float while the sum is not
        let ln_last = -y + (1..=x).map(|n| (y / n as f64).ln()).sum::<f64>();
        let (mut term, mut sum) = (1.0, 1.0);
        for n in (1..=x).rev() {
            term *= n as f64 / y;
            sum += term;
        }
        return ln_last.exp() * sum;
    }
    // TON's (1 + erf(z)) / 2, for z < 0
    erfc((y - x as f64) / (2.0 * y).sqrt()) / 2.0
}

/// The same for shardchain blocks, which come in chunks: a validator makes them only while it is in a
/// shard's group.
pub fn shard_create_prob(x: u32, y: f64, chunk: f64) -> f64 {
    if y < 0.0 || x as f64 >= y {
        return 0.5;
    }
    let chunks = y / chunk;
    // the lite-client gives 0 past 100 chunks; the estimate is the same, and the number shown is the formula's
    if x == 0 {
        return (-chunks).exp();
    }
    erfc((y - x as f64) / (2.0 * y * chunk).sqrt()) / 2.0
}

/// erfc(z) to within 1.2e-7 of itself (Numerical Recipes' `erfcc`): the chances are compared with 1e-5 and
/// 5e-3.
fn erfc(z: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.5 * z.abs());
    let poly = t * (1.00002368
        + t * (0.37409196
            + t * (0.09678418 + t * (-0.18628806 + t * (0.27886807 + t * (-1.13520398 + t * (1.48851587 + t * (-0.82215223 + t * 0.17087277))))))));
    let r = t * (-z * z - 1.26551223 + poly).exp();
    if z >= 0.0 { r } else { 2.0 - r }
}

/// The chance that validator `i` is among `k` drawn one by one from `weights`, each draw by weight among
/// those not drawn yet: how ever-node picks a shard's group. TON's lite-client estimates it by sampling
/// (`MtCarloComputeShare`); here it is computed, so that every voter gets the same number.
///
/// Drawing so orders the validators by independent exponential times, with the weights as rates: `i` is
/// drawn when fewer than `k` others come before it. With `v = 1 − e^(−w_i·t)`,
/// `share = ∫₀¹ P(fewer than k others by t(v)) dv`, and another `j` comes by then with chance
/// `1 − (1 − v)^(w_j/w_i)`. The integral is taken by the tanh-sinh rule.
pub fn share(weights: &[u64], k: usize, i: usize) -> f64 {
    if k >= weights.len() {
        return 1.0;
    }
    if k == 0 || weights[i] == 0 {
        return 0.0;
    }
    let own = weights[i] as f64;
    let rates: Vec<f64> = weights.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, w)| *w as f64 / own).collect();
    let step = 1.0 / 64.0;
    let mut total = 0.0;
    let mut few = vec![0.0; k];
    for n in -256..=256 {
        let u = n as f64 * step;
        let s = PI * u.sinh();
        // v = 1/(1 + e^-s) and its complement q = 1/(1 + e^s), without cancellation at either end
        let e = (-s.abs()).exp();
        let dv = PI * u.cosh() * e / ((1.0 + e) * (1.0 + e)) * step;
        let ln_q = if s > 0.0 { -(s + e.ln_1p()) } else { -e.ln_1p() };
        // the chances of 0..k−1 others having come
        few.fill(0.0);
        few[0] = 1.0;
        for r in &rates {
            let stays = (r * ln_q).exp();
            let comes = -(r * ln_q).exp_m1();
            for m in (1..k).rev() {
                few[m] = few[m] * stays + few[m - 1] * comes;
            }
            few[0] *= stays;
        }
        total += dv * few.iter().sum::<f64>();
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, rel: f64) -> bool {
        (a - b).abs() <= rel * b.abs()
    }

    /// Values of the lite-client's formulas, computed with C's erf.
    #[test]
    fn the_chances_are_ton_s() {
        for (x, y, expected) in [
            (0, 27.36, 1.3113027594676214e-12),
            (10, 27.36, 0.00013014736621381383),
            (25, 36.0, 0.03337650758481725),
            (21, 40.0, 0.0013315596295692678),
            (30, 27.0, 0.5),
        ] {
            assert!(close(create_prob(x, y), expected, 2e-7), "create_prob({x}, {y}) = {}", create_prob(x, y));
        }
        for (x, y, chunk, expected) in [(0, 9.0, 55.5, 0.8503033063369505), (5, 28.8, 47.6, 0.26017628422314154), (40, 30.0, 47.6, 0.5)] {
            let got = shard_create_prob(x, y, chunk);
            assert!(close(got, expected, 2e-7), "shard_create_prob({x}, {y}, {chunk}) = {got}");
        }
    }

    #[test]
    fn a_tiny_chance_is_zero_only_below_the_smallest_float() {
        // 20 blocks of 746 expected: e^(−746) is below the smallest float, the sum is about 1.25e-285
        let p = create_prob(20, 746.0);
        assert!(p > 1.2e-285 && p < 1.3e-285, "{p}");
        assert_eq!(create_prob(0, 800.0), 0.0);
        // no blocks over 150 chunks: e^(−150), not 0
        assert!(close(shard_create_prob(0, 150.0 * 47.6, 47.6), (-150.0f64).exp(), 1e-12));
    }

    /// Every way to draw `k` of `weights` in order, by weight among those left: each one's chance to be drawn.
    fn enumerated(weights: &[u64], k: usize) -> Vec<f64> {
        fn walk(weights: &[u64], k: usize, drawn: &mut Vec<usize>, chance: f64, out: &mut Vec<f64>) {
            if drawn.len() == k {
                drawn.iter().for_each(|&d| out[d] += chance);
                return;
            }
            let left: u64 = weights.iter().enumerate().filter(|(j, _)| !drawn.contains(j)).map(|(_, w)| w).sum();
            for j in 0..weights.len() {
                if !drawn.contains(&j) {
                    drawn.push(j);
                    walk(weights, k, drawn, chance * weights[j] as f64 / left as f64, out);
                    drawn.pop();
                }
            }
        }
        let mut out = vec![0.0; weights.len()];
        walk(weights, k, &mut Vec::new(), 1.0, &mut out);
        out
    }

    #[test]
    fn a_validator_s_share_is_its_chance_to_be_drawn() {
        // equal weights: k of n
        for i in [0, 7, 39] {
            assert!(close(share(&[5; 40], 7, i), 7.0 / 40.0, 1e-10), "{}", share(&[5; 40], 7, i));
        }
        // unequal weights, one of them tiny, against every way to draw
        let weights = [900, 1, 350, 350, 120, 4_000, 77, 2_500];
        for k in 1..weights.len() {
            let exact = enumerated(&weights, k);
            for (i, expected) in exact.iter().enumerate() {
                let got = share(&weights, k, i);
                assert!(close(got, *expected, 1e-9), "k {k}, validator {i}: {got} against {expected}");
            }
        }
        // the shares of a group add up to its size
        let weights: Vec<u64> = (1..=40).map(|n| n * n * 1_000).collect();
        let sum: f64 = (0..40).map(|i| share(&weights, 11, i)).sum();
        assert!(close(sum, 11.0, 1e-9), "{sum}");
        assert_eq!(share(&weights, 40, 3), 1.0);
    }

    fn set(weights: &[u64], main: u16) -> ValidatorSet {
        let list = weights
            .iter()
            .enumerate()
            .map(|(i, w)| crate::config::Validator { idx: i as u16, public_key: Default::default(), weight: *w, votable: true, tag: 0x53 })
            .collect();
        ValidatorSet { cell: Default::default(), utime_since: 0, utime_until: 0, main, total_weight: weights.iter().sum(), list }
    }

    fn catchain(isolate: bool, group: u32) -> CatchainConfig {
        CatchainConfig {
            isolate_mc_validators: isolate,
            shuffle_mc_validators: false,
            mc_catchain_lifetime: 250,
            shard_catchain_lifetime: 250,
            shard_validators_lifetime: 1_000,
            shard_validators_num: group,
        }
    }

    #[test]
    fn the_rule_judges_a_masterchain_validator_by_its_masterchain_blocks() {
        let set = set(&[10; 40], 40);
        let place = Place::of(&set, 3, &catchain(false, 7));
        assert!(close(place.mc_share, 1.0 / 40.0, 1e-12) && close(place.shard_share, 1.0 / 40.0, 1e-10));
        // its share of 1,200 masterchain blocks is 30
        let idle = place.judge(0, 1_200, 0, 1_300);
        assert!(idle.by_masterchain && close(idle.mc_expected, 30.0, 1e-12));
        assert_eq!(idle.estimate, Estimate::Severe);
        assert_eq!(place.judge(14, 1_200, 0, 1_300).estimate, Estimate::Moderate);
        assert_eq!(place.judge(29, 1_200, 0, 1_300).estimate, Estimate::Fine);
    }

    #[test]
    fn the_others_are_judged_by_their_shardchain_blocks() {
        let set = set(&[10; 40], 10);
        let place = Place::of(&set, 25, &catchain(false, 10));
        assert_eq!(place.mc_share, 0.0);
        let idle = place.judge(0, 1_200, 0, 40_000);
        assert!(!idle.by_masterchain && close(idle.shard_expected, 1_000.0, 1e-9));
        assert_eq!(idle.estimate, Estimate::Severe);
        assert_eq!(place.judge(0, 1_200, 990, 40_000).estimate, Estimate::Fine);
        // isolated: the masterchain's validators sit in no shard's group, the others share the groups
        let isolated = catchain(true, 10);
        assert_eq!(Place::of(&set, 2, &isolated).shard_share, 0.0);
        assert!(close(Place::of(&set, 25, &isolated).shard_share, 1.0 / 30.0, 1e-10));
    }

    /// The table of bands in docs/spec/complaints.md is what the rule gives on mainnet's masterchain: 44
    /// validators and 1,131 blocks an hour.
    #[test]
    fn the_docs_table_of_bands_is_what_the_rule_gives() {
        let docs = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/spec/complaints.md")).unwrap();
        let rows: Vec<Vec<&str>> = docs.lines().map(|line| line.split('|').map(str::trim).filter(|cell| !cell.is_empty()).collect()).collect();
        let hour = 1_131.0 / 44.0;
        for (label, expected) in [("1 hour", hour), ("1 round, 18.2 h", hour * 65_536.0 / 3_600.0), ("1 week", hour * 168.0), ("30 days", hour * 720.0)] {
            let last_under = |limit: f64| (0..expected as u32).rfind(|made| create_prob(*made, 0.9 * expected) < limit).unwrap();
            let (severe, moderate) = (last_under(SEVERE), last_under(MODERATE));
            let n = |blocks: u32| super::super::grouped(blocks as u128);
            let pct = |blocks: u32| format!("{:.0}%", blocks as f64 * 100.0 / expected);
            let row = [
                label.to_string(),
                n(expected.round() as u32),
                format!("{} or fewer ({})", n(severe), pct(severe)),
                format!("{} to {} ({} to {})", n(severe + 1), n(moderate), pct(severe + 1), pct(moderate)),
                format!("{} or more ({})", n(moderate + 1), pct(moderate + 1)),
            ];
            let found = rows.iter().find(|cells| cells.first() == Some(&label)).unwrap_or_else(|| panic!("no row {label}"));
            assert_eq!(found, &row.iter().map(String::as_str).collect::<Vec<_>>(), "{label}");
        }
    }
}
