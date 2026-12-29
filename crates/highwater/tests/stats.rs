//! The statistics against an independent implementation and against simulated runs.
use highwater::stats::across::{ratio_interval, summarize};
use highwater::stats::compare::{Correction, Evidence, Verdict, judge, mann_whitney};
use highwater::stats::trend::mann_kendall;
use serde_json::Value;

/// Written by scripts/stats_reference.py with SciPy.
fn reference() -> Value {
    serde_json::from_str(include_str!("data/stats_reference.json")).unwrap()
}

fn numbers(v: &Value) -> Vec<f64> {
    v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect()
}

#[track_caller]
fn close(found: f64, expected: &Value, tolerance: f64, what: &str) {
    let expected = expected.as_f64().unwrap();
    assert!((found - expected).abs() <= tolerance, "{what}: {found} instead of {expected}");
}

#[test]
fn two_groups_match_scipy() {
    for case in reference()["pairs"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let (a, b) = (numbers(&case["a"]), numbers(&case["b"]));
        let s = summarize(&a).unwrap();
        close(s.median, &case["median_a"], 1e-9, name);
        close(s.sd, &case["sd_a"], 1e-9, name);
        close(mann_whitney(&a, &b), &case["p"], 1e-6, name);
        close(Evidence::new(&a, &b).unwrap().delta.value, &case["cliffs_delta"], 1e-9, name);
        // Both sides resample at random, so the ends differ a little.
        let near = |(lo, hi): (f64, f64), expected: &Value, scale: f64| {
            close(lo, &expected[0], scale, name);
            close(hi, &expected[1], scale, name);
        };
        near(s.ci.unwrap(), &case["interval_a"], 0.15 * s.sd);
        near(ratio_interval(&a, &b), &case["ratio_interval"], 0.15 * s.sd / s.median);
    }
}

#[test]
fn trends_match_scipy() {
    for case in reference()["trends"].as_array().unwrap() {
        let tolerance = case["tolerance"].as_f64().unwrap();
        close(mann_kendall(&numbers(&case["values"])).p, &case["p"], tolerance, case["name"].as_str().unwrap());
    }
}

/// A fixed stream of skewed values, like running times: a floor with occasional long runs.
struct Runs(u64);

impl Runs {
    fn uniform(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as f64 + 0.5) / (1u64 << 31) as f64
    }

    fn group(&mut self, n: usize) -> Vec<f64> {
        (0..n).map(|_| 100.0 - 4.0 * self.uniform().ln()).collect()
    }
}

/// Experiments with identical configurations that still get at least one verdict.
fn false_verdicts(correction: Correction, experiments: usize) -> usize {
    let mut runs = Runs(1);
    (0..experiments)
        .filter(|_| {
            let baseline = runs.group(10);
            let evidence = (0..4).map(|_| Evidence::new(&baseline, &runs.group(10)).unwrap()).collect();
            judge(evidence, 0.0, correction).iter().any(|c| c.verdict != Verdict::Inconclusive)
        })
        .count()
}

#[test]
fn identical_configurations_rarely_get_a_verdict() {
    let experiments = 300;
    let wrong = false_verdicts(Correction::Holm, experiments);
    // 5 % are allowed. The limit adds two standard errors of this small simulation.
    assert!(wrong <= 22, "{wrong} of {experiments}");
    let uncorrected = false_verdicts(Correction::None, experiments);
    assert!(uncorrected > wrong, "{uncorrected} without and {wrong} with a correction");
}

#[test]
fn intervals_cover_the_true_median() {
    let mut runs = Runs(2);
    let truth = 100.0 + 4.0 * std::f64::consts::LN_2;
    let experiments = 1000;
    let covered = (0..experiments)
        .filter(|_| {
            let (lo, hi) = summarize(&runs.group(10)).unwrap().ci.unwrap();
            lo <= truth && truth <= hi
        })
        .count();
    // The larger simulation described in docs/methodology.md found 93 to 94 %.
    assert!((910..=970).contains(&covered), "{covered} of {experiments}");
}
