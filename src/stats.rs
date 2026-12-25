//! The statistics rules every area shares.

use serde::Serialize;

pub fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let mid = v.len() / 2;
    Some(if v.len() % 2 == 1 {
        v[mid]
    } else {
        (v[mid - 1] + v[mid]) / 2.0
    })
}

/// Nearest-rank percentile, `p` in 0..1. `None` unless at least ten samples
/// lie beyond it: 20 samples for p50, 1,000 for p99.
pub fn percentile(samples: &[f64], p: f64) -> Option<f64> {
    let n = samples.len();
    if (n as f64) * (1.0 - p) < 10.0 - 1e-6 {
        return None;
    }
    let mut v = samples.to_vec();
    v.sort_by(f64::total_cmp);
    let rank = ((n as f64) * p).ceil() as usize;
    Some(v[rank.clamp(1, n) - 1])
}

/// Sample standard deviation divided by the mean.
pub fn cov(values: &[f64]) -> Option<f64> {
    if values.len() < 2 {
        return None;
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    if mean <= 0.0 {
        return None;
    }
    let var = values.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0);
    Some(var.sqrt() / mean)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stability {
    /// Too few repeats to judge (`--quick`).
    Rough,
    Steady,
    SomeVariation,
    Unstable,
}

impl Stability {
    pub fn label(self) -> &'static str {
        match self {
            Stability::Rough => "rough",
            Stability::Steady => "steady",
            Stability::SomeVariation => "some variation",
            Stability::Unstable => "unstable, do not compare",
        }
    }
}

/// Repeats of one measurement: every raw value and what they add up to.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub unit: &'static str,
    pub higher_is_better: bool,
    pub repeats: Vec<f64>,
    pub median: f64,
    pub min: f64,
    pub max: f64,
    pub cov: Option<f64>,
    pub stability: Stability,
    /// Every repeat worse than the one before, ending at least 10% worse.
    pub worsened_steadily: bool,
}

impl Summary {
    pub fn new(unit: &'static str, higher_is_better: bool, repeats: &[f64]) -> Option<Self> {
        let median = median(repeats)?;
        let cov = cov(repeats);
        let stability = match cov {
            _ if repeats.len() < 5 => Stability::Rough,
            Some(c) if c <= 0.05 => Stability::Steady,
            Some(c) if c <= 0.10 => Stability::SomeVariation,
            _ => Stability::Unstable,
        };
        let (first, last) = (repeats[0], repeats[repeats.len() - 1]);
        let worsened_steadily = repeats.len() >= 3
            && if higher_is_better {
                repeats.windows(2).all(|w| w[1] < w[0]) && last <= first * 0.9
            } else {
                repeats.windows(2).all(|w| w[1] > w[0]) && last >= first * 1.1
            };
        Some(Self {
            unit,
            higher_is_better,
            repeats: repeats.to_vec(),
            median,
            min: repeats.iter().copied().fold(f64::INFINITY, f64::min),
            max: repeats.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            cov,
            stability,
            worsened_steadily,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_of_odd_and_even() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), Some(2.5));
        assert_eq!(median(&[]), None);
    }

    #[test]
    fn percentiles_need_ten_samples_beyond() {
        let v: Vec<f64> = (1..=1000).map(f64::from).collect();
        assert_eq!(percentile(&v, 0.99), Some(990.0));
        assert_eq!(percentile(&v[..999], 0.99), None);
        assert_eq!(percentile(&v[..20], 0.5), Some(10.0));
        assert_eq!(percentile(&v[..19], 0.5), None);
        assert_eq!(percentile(&v, 0.999), None);
    }

    #[test]
    fn stability_bands() {
        let s = |v: &[f64]| Summary::new("x", true, v).unwrap().stability;
        assert_eq!(s(&[100.0, 101.0, 99.0, 100.0, 100.0]), Stability::Steady);
        assert_eq!(
            s(&[100.0, 108.0, 92.0, 100.0, 107.0]),
            Stability::SomeVariation
        );
        assert_eq!(s(&[100.0, 150.0, 60.0, 100.0, 100.0]), Stability::Unstable);
        assert_eq!(s(&[100.0, 100.0, 100.0]), Stability::Rough);
    }

    #[test]
    fn steady_decline_is_direction_aware() {
        let down = [100.0, 97.0, 94.0, 91.0, 88.0];
        assert!(Summary::new("x", true, &down).unwrap().worsened_steadily);
        assert!(!Summary::new("x", false, &down).unwrap().worsened_steadily);
    }
}
