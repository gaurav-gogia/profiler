//! The statistics against an independent implementation and against simulated runs.
use highwater::stats::across::{ratio_interval, summarize};
use highwater::stats::compare::{Correction, Evidence, Verdict, judge, mann_whitney};
use highwater::stats::gate::{Outcome, decide};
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

#[test]
fn rounds_match_scipy() {
    for case in reference()["rounds"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let e = Evidence::paired(&numbers(&case["a"]), &numbers(&case["b"])).unwrap();
        close(e.p, &case["p"], 1e-9, name);
        let percent = |ratio: &Value| Value::from((ratio.as_f64().unwrap() - 1.0) * 100.0);
        match case.get("ratio") {
            Some(ratio) => {
                close(e.change.unwrap(), &percent(ratio), 1e-9, name);
                let (lo, hi) = e.ci.unwrap();
                close(lo, &percent(&case["interval"][0]), 0.5, name);
                close(hi, &percent(&case["interval"][1]), 0.5, name);
            }
            None => assert_eq!((e.change, e.ci), (None, None), "{name}"),
        }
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

    /// The machine is up to 30 % slower in some rounds than in others.
    fn speeds(&mut self, n: usize) -> Vec<f64> {
        (0..n).map(|_| 1.0 + 0.3 * self.uniform()).collect()
    }

    /// Runs that were measured in rounds with these speeds.
    fn in_rounds(&mut self, speeds: &[f64]) -> Vec<f64> {
        self.group(speeds.len()).iter().zip(speeds).map(|(v, s)| v * s).collect()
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
fn rounds_find_more_without_more_false_verdicts() {
    let mut runs = Runs(3);
    let experiments = 1000;
    // Without any difference, with 4 candidates and all tests corrected together.
    let wrong = (0..experiments)
        .filter(|_| {
            let speeds = runs.speeds(10);
            let baseline = runs.in_rounds(&speeds);
            let evidence = (0..4).map(|_| Evidence::paired(&baseline, &runs.in_rounds(&speeds)).unwrap()).collect();
            judge(evidence, 0.0, Correction::Holm).iter().any(|c| c.verdict != Verdict::Inconclusive)
        })
        .count();
    // 5 % and two standard errors of this simulation.
    assert!(wrong <= 64, "{wrong} of {experiments}");

    // With a difference of 8 %.
    let (mut together, mut apart, mut covered) = (0, 0, 0);
    for _ in 0..experiments {
        let speeds = runs.speeds(10);
        let baseline = runs.in_rounds(&speeds);
        let slower: Vec<f64> = runs.in_rounds(&speeds).iter().map(|v| v * 1.08).collect();
        let found = |e: Evidence| judge(vec![e], 0.0, Correction::Holm)[0].verdict == Verdict::Higher;
        let paired = Evidence::paired(&baseline, &slower).unwrap();
        covered += usize::from(paired.ci.is_some_and(|(lo, hi)| lo <= 8.0 && 8.0 <= hi));
        together += usize::from(found(paired));
        apart += usize::from(found(Evidence::new(&baseline, &slower).unwrap()));
    }
    println!("false {wrong}, found by round {together}, found apart {apart}, covered {covered} of {experiments}");
    assert!(together > 2 * apart, "{together} by round and {apart} apart");
    assert!((910..=980).contains(&covered), "{covered} of {experiments}");
}

/// How often the regression check gives this outcome for one of several candidates that need
/// `change` percent more than the baseline.
fn outcomes(wanted: Outcome, change: f64, limit: f64, candidates: usize, experiments: usize) -> usize {
    let mut runs = Runs(4);
    (0..experiments)
        .filter(|_| {
            let baseline = runs.group(10);
            let candidate =
                |runs: &mut Runs| -> Vec<f64> { runs.group(10).iter().map(|v| v * (1.0 + change / 100.0)).collect() };
            let evidence = (0..candidates).map(|_| Evidence::new(&baseline, &candidate(&mut runs)).unwrap()).collect();
            judge(evidence, 1.0, Correction::Holm).iter().any(|c| decide(c, limit, false) == wanted)
        })
        .count()
}

#[test]
fn the_regression_check_is_rarely_wrong() {
    let experiments = 1000;
    let questions = [
        // The strictest limit is the hardest: every candidate is as good as the baseline.
        (Outcome::Worse, 0.0, 0.0, 4),
        (Outcome::Worse, 5.0, 5.0, 1),
        // Just beyond the limit, an all-clear is wrong.
        (Outcome::NotWorse, 5.1, 5.0, 1),
        (Outcome::Worse, 15.0, 5.0, 1),
        (Outcome::NotWorse, 0.0, 10.0, 1),
    ];
    let [false_alarms, at_the_limit, missed, found, cleared] = std::thread::scope(|s| {
        questions
            .map(|(wanted, change, limit, candidates)| {
                s.spawn(move || outcomes(wanted, change, limit, candidates, experiments))
            })
            .map(|t| t.join().unwrap())
    });
    println!("alarms {false_alarms}, at the limit {at_the_limit}, missed {missed}, found {found}, cleared {cleared}");
    // 5 % and two standard errors of this simulation.
    for wrong in [false_alarms, at_the_limit, missed] {
        assert!(wrong <= 64, "{wrong} of {experiments}");
    }
    assert!(found > 950 && cleared > 950, "{found} and {cleared} of {experiments}");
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
