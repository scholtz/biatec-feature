//! Experiment statistics.

use serde::Serialize;
use statrs::distribution::{ChiSquared, ContinuousCDF, Normal};

/// Below this, unequal group sizes are not explained by chance.
pub const SRM_THRESHOLD: f64 = 0.001;
/// Fewer units per variant do not justify the normal approximation.
pub const MIN_UNITS: f64 = 30.0;

/// Sums over the units of one variant.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sample {
    pub units: f64,
    pub sum: f64,
    pub sum_of_squares: f64,
}

impl Sample {
    pub fn mean(self) -> f64 {
        if self.units > 0.0 { self.sum / self.units } else { 0.0 }
    }

    fn variance(self) -> f64 {
        if self.units < 2.0 {
            return 0.0;
        }
        let mean = self.mean();
        ((self.sum_of_squares - self.units * mean * mean) / (self.units - 1.0)).max(0.0)
    }
}

#[derive(Debug, Serialize, PartialEq)]
pub struct Comparison {
    pub difference: f64,
    /// 95% confidence interval of the difference.
    pub interval: [f64; 2],
    /// Relative to the control, if that is not zero.
    pub lift: Option<f64>,
    /// Valid for one look at a sample size that was fixed in advance.
    pub p_value: f64,
    /// Valid at any time, also when results are checked repeatedly.
    pub sequential_p_value: f64,
}

/// Compares means with Welch's z-test and a mixture sequential probability
/// ratio test (Johari et al., "Always Valid Inference").
pub fn compare(control: Sample, treatment: Sample) -> Option<Comparison> {
    if control.units < MIN_UNITS || treatment.units < MIN_UNITS {
        return None;
    }
    let variance = control.variance() / control.units + treatment.variance() / treatment.units;
    if variance <= 0.0 {
        return None;
    }
    let difference = treatment.mean() - control.mean();
    let error = variance.sqrt();
    let normal = Normal::standard();
    let p_value = 2.0 * normal.sf((difference / error).abs());

    // The mixing variance expects effects of about a tenth of a standard
    // deviation. Other sizes are still valid, but take longer to detect.
    let spread = (control.variance() + treatment.variance()) / 2.0;
    let mixing = 0.01 * spread;
    let log_ratio = 0.5 * (variance / (variance + mixing)).ln()
        + mixing * difference * difference / (2.0 * variance * (variance + mixing));
    Some(Comparison {
        difference,
        interval: [difference - 1.959_964 * error, difference + 1.959_964 * error],
        lift: (control.mean() != 0.0).then(|| difference / control.mean().abs()),
        p_value,
        sequential_p_value: (-log_ratio).exp().min(1.0),
    })
}

/// Sums over the units of one variant, with what the same units did before.
#[derive(Debug, Clone, Copy, Default)]
pub struct Paired {
    pub outcome: Sample,
    pub sum_before: f64,
    pub sum_of_squares_before: f64,
    pub sum_of_products: f64,
}

/// What CUPED made of two groups.
#[derive(Debug, Clone, Copy)]
pub struct Adjusted {
    pub control: Sample,
    pub treatment: Sample,
    /// Weight of the covariate.
    pub theta: f64,
    /// Of outcome and covariate, within the groups.
    pub correlation: f64,
}

/// Controlled-experiment Using Pre-Experiment Data (Deng et al., 2013): the
/// outcome minus theta times what the unit did before, where theta is the
/// regression coefficient within the groups. The difference of the groups keeps
/// its expected value, because the groups were formed by chance, and its
/// variance shrinks by the square of the correlation.
pub fn cuped(control: Paired, treatment: Paired) -> Option<Adjusted> {
    let (mut covariance, mut variance, mut spread) = (0.0, 0.0, 0.0);
    for group in [control, treatment] {
        let n = group.outcome.units;
        if n < 2.0 {
            return None;
        }
        let (mean_y, mean_x) = (group.outcome.sum / n, group.sum_before / n);
        covariance += group.sum_of_products - n * mean_x * mean_y;
        variance += group.sum_of_squares_before - n * mean_x * mean_x;
        spread += group.outcome.sum_of_squares - n * mean_y * mean_y;
    }
    // A covariate that is the same for everybody tells nothing.
    if variance <= 1e-9 * (control.outcome.units + treatment.outcome.units) || spread <= 0.0 {
        return None;
    }
    let theta = covariance / variance;
    let adjust = |group: Paired| Sample {
        units: group.outcome.units,
        sum: group.outcome.sum - theta * group.sum_before,
        sum_of_squares: group.outcome.sum_of_squares - 2.0 * theta * group.sum_of_products
            + theta * theta * group.sum_of_squares_before,
    };
    Some(Adjusted {
        control: adjust(control),
        treatment: adjust(treatment),
        theta,
        correlation: (covariance / (variance * spread).sqrt()).clamp(-1.0, 1.0),
    })
}

/// p-value of the chi-squared test that units were split as configured.
/// `groups` has observed units and configured weight of each variant.
pub fn sample_ratio(groups: &[(f64, f64)]) -> Option<f64> {
    let groups: Vec<_> = groups.iter().filter(|(_, weight)| *weight > 0.0).collect();
    let units: f64 = groups.iter().map(|g| g.0).sum();
    let weights: f64 = groups.iter().map(|g| g.1).sum();
    if groups.len() < 2 || units < 2.0 * MIN_UNITS {
        return None;
    }
    let statistic: f64 = groups
        .iter()
        .map(|(observed, weight)| {
            let expected = units * weight / weights;
            (observed - expected).powi(2) / expected
        })
        .sum();
    Some(ChiSquared::new(groups.len() as f64 - 1.0).ok()?.sf(statistic))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::{RngExt, SeedableRng};

    fn conversions(units: f64, converted: f64) -> Sample {
        Sample { units, sum: converted, sum_of_squares: converted }
    }

    #[test]
    fn known_result() {
        // 200/1000 against 250/1000, z = 2.6808 with unpooled variance.
        let c = compare(conversions(1000.0, 200.0), conversions(1000.0, 250.0)).unwrap();
        assert!((c.difference - 0.05).abs() < 1e-12);
        assert!((c.lift.unwrap() - 0.25).abs() < 1e-12);
        assert!((c.p_value - 0.007343).abs() < 1e-6, "{}", c.p_value);
        assert!(c.interval[0] > 0.0 && c.sequential_p_value > c.p_value);
    }

    #[test]
    fn small_or_constant_samples_have_no_result() {
        assert!(compare(conversions(10.0, 1.0), conversions(1000.0, 1.0)).is_none());
        assert!(compare(conversions(100.0, 0.0), conversions(100.0, 0.0)).is_none());
    }

    #[test]
    fn sample_ratio_mismatch() {
        assert!(sample_ratio(&[(5000.0, 50.0), (5050.0, 50.0)]).unwrap() > 0.5);
        assert!(sample_ratio(&[(5000.0, 50.0), (5500.0, 50.0)]).unwrap() < SRM_THRESHOLD);
        assert!(sample_ratio(&[(9000.0, 90.0), (1000.0, 10.0)]).unwrap() > 0.99);
        // statistic 4, one degree of freedom
        let p = sample_ratio(&[(5100.0, 1.0), (4900.0, 1.0)]).unwrap();
        assert!((p - 0.0455).abs() < 1e-4, "{p}");
    }

    fn paired(units: &[(f64, f64)]) -> Paired {
        let mut sums = Paired::default();
        for &(before, after) in units {
            sums.outcome.units += 1.0;
            sums.outcome.sum += after;
            sums.outcome.sum_of_squares += after * after;
            sums.sum_before += before;
            sums.sum_of_squares_before += before * before;
            sums.sum_of_products += before * after;
        }
        sums
    }

    #[test]
    fn cuped_narrows_the_interval_and_keeps_the_difference() {
        let mut rng = StdRng::seed_from_u64(3);
        let mut group = |effect: f64| {
            let units: Vec<(f64, f64)> = (0..2_000)
                .map(|_| {
                    // Habits last: what a unit did before explains most of what it does.
                    let before = 10.0 + 5.0 * (rng.random::<f64>() - 0.5);
                    let after = before + (rng.random::<f64>() - 0.5) + effect;
                    (before, after)
                })
                .collect();
            paired(&units)
        };
        let (control, treatment) = (group(0.0), group(0.2));
        let plain = compare(control.outcome, treatment.outcome).unwrap();
        let adjusted = cuped(control, treatment).unwrap();
        let better = compare(adjusted.control, adjusted.treatment).unwrap();
        assert!((adjusted.theta - 1.0).abs() < 0.05, "{}", adjusted.theta);
        assert!(adjusted.correlation > 0.9);
        let width = |c: &Comparison| c.interval[1] - c.interval[0];
        assert!(width(&better) < width(&plain) / 3.0, "{} {}", width(&better), width(&plain));
        assert!((better.difference - 0.2).abs() < 0.05, "{}", better.difference);
        assert!(better.p_value < plain.p_value);
    }

    #[test]
    fn cuped_needs_a_covariate_that_differs() {
        let same = paired(&[(1.0, 1.0), (1.0, 3.0), (1.0, 2.0)]);
        assert!(cuped(same, same).is_none());
        assert!(cuped(Paired::default(), same).is_none());
        // Nobody did anything before: the covariate is zero for everybody.
        let nothing = paired(&[(0.0, 1.0), (0.0, 3.0), (0.0, 2.0)]);
        assert!(cuped(nothing, nothing).is_none());
    }

    /// Looks at an A/A test after every 100 units. The fixed-horizon test
    /// raises false alarms far too often; the sequential one must not.
    #[test]
    fn peeking_is_safe_with_the_sequential_test() {
        let mut rng = StdRng::seed_from_u64(7);
        let (mut naive, mut sequential) = (0, 0);
        const RUNS: usize = 400;
        for _ in 0..RUNS {
            let mut samples = [Sample::default(); 2];
            let (mut naive_hit, mut sequential_hit) = (false, false);
            for unit in 1..=10_000 {
                let sample = &mut samples[unit % 2];
                let value = f64::from(u8::from(rng.random::<f64>() < 0.2));
                sample.units += 1.0;
                sample.sum += value;
                sample.sum_of_squares += value;
                if unit % 100 == 0
                    && let Some(c) = compare(samples[0], samples[1])
                {
                    naive_hit |= c.p_value < 0.05;
                    sequential_hit |= c.sequential_p_value < 0.05;
                }
            }
            naive += usize::from(naive_hit);
            sequential += usize::from(sequential_hit);
        }
        assert!(naive > RUNS / 5, "naive peeking: {naive} of {RUNS}");
        assert!(sequential <= RUNS / 20, "sequential: {sequential} of {RUNS}");
    }
}
