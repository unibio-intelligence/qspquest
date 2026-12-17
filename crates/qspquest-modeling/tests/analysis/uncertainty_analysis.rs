//! Global sensitivity, virtual populations and posterior sampling against
//! closed-form references.
use qspquest_modeling::analysis::{execute, plan, AnalysisError, CancelFlag, Control, NoControl};
use qspquest_modeling::document::CompiledDocument;
use serde_json::{json, Value};
use std::f64::consts::PI;
use std::sync::Arc;

fn compile(source: &str) -> Arc<CompiledDocument> {
    qspquest_modeling::language::parse(source)
        .unwrap()
        .compile()
        .unwrap()
}

/// Algebraic outputs of the parameters; the state only supplies a time grid.
fn algebraic(outputs: &str) -> Arc<CompiledDocument> {
    compile(&format!(
        "model algebraic\n time_unit = h\nparameters\n x1 = 0.5 [1] identity\n x2 = 0.5 [1] identity\n x3 = 0.5 [1] identity\n k = 1 [1/h] log\nstates\n a = 1 [1]\ndynamics\n d/dt(a) = -k * a\noutputs\n{outputs}end\n"
    ))
}

fn run() -> Value {
    json!({
        "schema": "qspquest.run/v0.1",
        "solver": "diffsol_bdf",
        "budgets": {"solver_callbacks": 100000, "events": 10, "output_values": 1000},
        "regimen": {
            "end": {"value": 1.0, "unit": "h"},
            "samples": [],
            "observations": [{"time": {"value": 1.0, "unit": "h"}, "side": "post"}],
            "administrations": [],
            "rtol": 1e-8,
            "atol": 1e-10
        }
    })
}

fn uniform(name: &str, lower: f64, upper: f64) -> Value {
    json!({"name": name, "lower": lower, "upper": upper, "unit": "1"})
}

fn call(
    model: &Arc<CompiledDocument>,
    operation: &str,
    arguments: Value,
) -> Result<Value, AnalysisError> {
    execute(Some(model), operation, &arguments, &mut NoControl)
}

fn estimates(readout: &Value, family: &str) -> Vec<f64> {
    readout[family]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["estimate"].as_f64().unwrap())
        .collect()
}

fn ishigami_request(base_samples: u64, workers: u64) -> Value {
    json!({
        "run": run(),
        "parameters": [uniform("x1", -PI, PI), uniform("x2", -PI, PI), uniform("x3", -PI, PI)],
        "readouts": [{"output": "y", "row": 0, "name": "ishigami"}],
        "base_samples": base_samples,
        "bootstrap": 100,
        "seed": 11,
        "workers": workers,
    })
}

fn ishigami() -> Arc<CompiledDocument> {
    algebraic(" y = sin(x1) + 7 * sin(x2)^2 + 0.1 * x3^4 * sin(x1) [1]\n")
}

#[test]
fn sobol_indices_of_the_ishigami_function_match_their_closed_form() {
    // Ishigami (a = 7, b = 0.1): Saltelli et al. (2008), section 4.
    let (a, b) = (7.0_f64, 0.1_f64);
    let v1 = 0.5 * (1.0 + b * PI.powi(4) / 5.0).powi(2);
    let v2 = a * a / 8.0;
    let v13 = b * b * PI.powi(8) * (1.0 / 18.0 - 1.0 / 50.0);
    let v = v1 + v2 + v13;
    let first = [v1 / v, v2 / v, 0.0];
    let total = [(v1 + v13) / v, v2 / v, v13 / v];
    let model = ishigami();
    let result = call(&model, "global_sensitivity", ishigami_request(2048, 4)).unwrap();
    assert_eq!(result["simulations"], json!(2048 * 5));
    assert_eq!(result["failed_samples"], json!(0));
    let readout = &result["readouts"][0];
    assert!((readout["variance"].as_f64().unwrap() - v).abs() / v < 0.05);
    for (i, (s, st)) in estimates(readout, "first_order")
        .iter()
        .zip(estimates(readout, "total_order"))
        .enumerate()
    {
        assert!(
            (s - first[i]).abs() < 0.06,
            "S{i} = {s}, exact {}",
            first[i]
        );
        assert!(
            (st - total[i]).abs() < 0.06,
            "ST{i} = {st}, exact {}",
            total[i]
        );
        let interval = readout["total_order"][i]["interval"].as_array().unwrap();
        let (lo, hi) = (interval[0].as_f64().unwrap(), interval[1].as_f64().unwrap());
        assert!(lo <= st && st <= hi);
    }
    // x3 acts only through its interaction with x1: zero first order, positive PRCC magnitude near zero.
    assert_eq!(readout["prcc"].as_array().unwrap().len(), 3);
    // The same seed gives the same indices for any worker count.
    let serial = call(&model, "global_sensitivity", ishigami_request(2048, 1)).unwrap();
    assert_eq!(serial["readouts"], result["readouts"]);
    assert_eq!(serial["identity"], result["identity"]);
}

#[test]
fn sparse_readout_bootstrap_counts_undefined_replicates() {
    // y varies only when x1 > 0.99, so few base samples differ and many
    // resamples omit all of them.
    let model = algebraic(" y = max(x1 - 0.99, 0) [1]\n");
    let sobol = |seed: u64| {
        call(
            &model,
            "global_sensitivity",
            json!({
                "run": run(),
                "parameters": [uniform("x1", 0.0, 1.0), uniform("x2", 0.0, 1.0)],
                "readouts": [{"output": "y", "row": 0}],
                "base_samples": 64, "bootstrap": 100, "seed": seed,
            }),
        )
        .unwrap()
    };
    // Over 10% undefined: the intervals are omitted.
    let omitted = sobol(1);
    let readout = &omitted["readouts"][0];
    assert_eq!(readout["bootstrap_replicates"], json!(65));
    assert!(readout["first_order"][0]["estimate"].is_number());
    assert!(readout["first_order"][0]["interval"].is_null());
    assert!(omitted["warnings"]
        .to_string()
        .contains("intervals are omitted"));
    // At most 10%: dropped, counted and the intervals kept.
    let dropped = sobol(2);
    let readout = &dropped["readouts"][0];
    assert_eq!(readout["bootstrap_replicates"], json!(92));
    assert!(readout["first_order"][0]["interval"].is_array());
    assert!(dropped["warnings"].to_string().contains("were dropped"));
}

#[test]
fn sampled_invariant_violations_are_failed_candidates() {
    // With k > 1 1/h the state crosses zero before 1 h, breaking its declared
    // invariant; such candidates fail without ending the population.
    let model = compile("model shrink\n time_unit = h\nparameters\n k = 0.5 [1/h] log\nstates\n a = 1 [1]\ndynamics\n d/dt(a) = -k\noutputs\n y = a [1]\ninvariants\n nonnegative(a)\nend\n");
    let result = call(
        &model,
        "virtual_population",
        json!({
            "run": run(),
            "parameters": [{"name": "k", "lower": 0.2, "upper": 2.0, "unit": "1/h"}],
            "readouts": [{"output": "y", "row": 0}],
            "count": 10, "max_candidates": 64, "seed": 3,
        }),
    )
    .unwrap();
    assert_eq!(result["status"], json!("complete"));
    assert!(result["simulation_failures"].as_u64().unwrap() > 0);
    // A fast oscillation exhausts one run's own solver budget (work_budget),
    // which also fails the candidate rather than the population.
    let oscillator = compile("model oscillator\n time_unit = h\nparameters\n w = 1 [1/h] log\nstates\n a = 1 [1]\n b = 0 [1]\ndynamics\n d/dt(a) = w * b\n d/dt(b) = -w * a\noutputs\n y = a [1]\nend\n");
    let mut limited = run();
    limited["budgets"]["solver_callbacks"] = json!(400);
    let result = call(
        &oscillator,
        "virtual_population",
        json!({
            "run": limited,
            "parameters": [{"name": "w", "lower": 1.0, "upper": 1000.0, "unit": "1/h"}],
            "readouts": [{"output": "y", "row": 0}],
            "count": 10, "max_candidates": 64, "seed": 3,
        }),
    )
    .unwrap();
    assert!(
        result["simulation_failures"].as_u64().unwrap() > 0,
        "{}",
        result["warnings"]
    );
    assert!(result["plausible_count"].as_u64().unwrap() > 0);
}

#[test]
fn additive_linear_model_has_exact_variance_shares_and_second_order_zero() {
    // y = 2 x1 + x2 with x1 ~ U(0, 1), x2 ~ U(0, 3): Var = 4/12 + 9/12.
    let model = algebraic(" y = 2 * x1 + x2 [1]\n");
    let result = call(
        &model,
        "global_sensitivity",
        json!({
            "run": run(),
            "parameters": [uniform("x1", 0.0, 1.0), uniform("x2", 0.0, 3.0)],
            "readouts": [{"output": "y", "row": 0}],
            "base_samples": 1024,
            "second_order": true,
            "bootstrap": 0,
        }),
    )
    .unwrap();
    assert_eq!(result["simulations"], json!(1024 * 6));
    let readout = &result["readouts"][0];
    let first = estimates(readout, "first_order");
    let total = estimates(readout, "total_order");
    for (i, exact) in [4.0 / 13.0, 9.0 / 13.0].iter().enumerate() {
        assert!((first[i] - exact).abs() < 0.04, "{first:?}");
        // Jansen's estimator is exact for additive models up to sampling of V.
        assert!((total[i] - exact).abs() < 0.04, "{total:?}");
    }
    assert!(estimates(readout, "second_order")[0].abs() < 0.04);
    assert_eq!(readout["first_order"][0]["interval"], Value::Null);
}

#[test]
fn sobol_admission_reports_cost_and_rejects_bad_requests_before_simulating() {
    let model = ishigami();
    let planned = plan(Some(&model), "global_sensitivity", &ishigami_request(64, 1)).unwrap();
    assert_eq!(planned["required_simulations"], json!(64 * 5));
    assert_eq!(planned["stochastic"], json!(true));
    assert_eq!(planned["readouts"][0]["unit"], json!("1"));
    let mut over = ishigami_request(64, 1);
    over["max_simulations"] = json!(100);
    let error = call(&model, "global_sensitivity", over.clone()).unwrap_err();
    assert_eq!(error.code, "budget");
    assert_eq!(
        plan(Some(&model), "global_sensitivity", &over)
            .unwrap_err()
            .code,
        "budget"
    );
    // Estimation after the simulations is bounded separately:
    // 2001 x 65536 x 1 readout x 9 index terms.
    let mut bootstrap = ishigami_request(65_536, 1);
    bootstrap["bootstrap"] = json!(2000);
    bootstrap["second_order"] = json!(true);
    bootstrap["max_simulations"] = json!(1_000_000);
    let error = plan(Some(&model), "global_sensitivity", &bootstrap).unwrap_err();
    assert_eq!(error.code, "budget");
    assert!(
        error.message.contains("estimator evaluations"),
        "{}",
        error.message
    );
    let mut row = ishigami_request(64, 1);
    row["readouts"] = json!([{"output": "y", "row": 5}]);
    assert!(call(&model, "global_sensitivity", row)
        .unwrap_err()
        .message
        .contains("outside"));
    let mut unknown = ishigami_request(64, 1);
    unknown["parameters"][0]["name"] = json!("x9");
    assert!(call(&model, "global_sensitivity", unknown).is_err());
    // Rows only at one time (either side of t = 1 h) have no duration, and
    // explicit observations keep their requested order: exposure_summary
    // refuses both grids, so an AUC readout is refused at admission instead
    // of failing every run.
    let point = |t: f64, side: &str| json!({"time": {"value": t, "unit": "h"}, "side": side});
    for grid in [
        json!([point(1.0, "pre"), point(1.0, "post")]),
        json!([point(0.0, "post"), point(2.0, "post"), point(1.0, "post")]),
    ] {
        let mut request = ishigami_request(64, 1);
        request["run"]["regimen"]["end"] = json!({"value": 2.0, "unit": "h"});
        request["run"]["regimen"]["observations"] = grid;
        request["readouts"] = json!([{"output": "y", "metric": "auc"}]);
        for refused in [
            plan(Some(&model), "global_sensitivity", &request).unwrap_err(),
            call(&model, "global_sensitivity", request).unwrap_err(),
        ] {
            assert!(
                refused
                    .message
                    .contains("cannot integrate the run's result rows"),
                "{}",
                refused.message
            );
        }
    }
}

#[test]
fn failed_samples_are_dropped_only_within_the_declared_fraction() {
    // log of a negative value is not finite on a small part of the range.
    let model = algebraic(" y = log(x1) + x2 [1]\n");
    let request = |fraction: f64| {
        json!({
            "run": run(),
            "parameters": [uniform("x1", -0.05, 1.0), uniform("x2", 0.0, 1.0)],
            "readouts": [{"output": "y", "row": 0}],
            "base_samples": 256,
            "bootstrap": 0,
            "max_failure_fraction": fraction,
        })
    };
    let strict = call(&model, "global_sensitivity", request(0.0)).unwrap_err();
    assert_eq!(strict.code, "domain");
    let tolerant = call(&model, "global_sensitivity", request(0.3)).unwrap();
    let failed = tolerant["failed_samples"].as_u64().unwrap();
    assert!(failed > 0 && failed < 77, "{failed}");
    assert_eq!(
        tolerant["successful_samples"].as_u64().unwrap() + failed,
        256
    );
    assert_eq!(tolerant["failures"][0]["status"], json!("failed"));
    // Survivors are selected jointly, so no p-value assumes independence.
    let prcc = &tolerant["readouts"][0]["prcc"][0];
    assert!(
        prcc["estimate"].is_number() && prcc["p_value"].is_null(),
        "{prcc}"
    );
    assert!(tolerant["warnings"][0]
        .as_str()
        .unwrap()
        .contains("failed and were excluded"));
    let mut small = request(0.3);
    small["base_samples"] = json!(16);
    assert_eq!(
        call(&model, "global_sensitivity", small).unwrap_err().code,
        "invalid_input"
    );
}

/// Cancels after `stop_after` boundaries and keeps the retained state.
struct Interrupting {
    stop_after: usize,
    seen: usize,
    saved: Option<Value>,
    resume: Option<Value>,
    flag: CancelFlag,
}

impl Control for Interrupting {
    fn start(&mut self, _: &str, _: &Value) -> Result<Option<Value>, AnalysisError> {
        Ok(self.resume.take())
    }
    fn wants_state(&self, _: usize, _: bool) -> bool {
        false
    }
    fn boundary(&mut self, _: &Value, _: Option<Value>) -> Result<(), AnalysisError> {
        self.seen += 1;
        if self.seen == self.stop_after {
            self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }
    fn retain(&mut self, state: Value) -> Result<(), AnalysisError> {
        self.saved = Some(state);
        Ok(())
    }
    fn cancel_flag(&self) -> Option<CancelFlag> {
        Some(self.flag.clone())
    }
}

fn interrupting(stop_after: usize, resume: Option<Value>) -> Interrupting {
    Interrupting {
        stop_after,
        seen: 0,
        saved: None,
        resume,
        flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    }
}

/// Interrupt an operation, resume it from the retained state and compare with
/// an uninterrupted run.
pub fn assert_resumes_identically(
    model: &Arc<CompiledDocument>,
    operation: &str,
    request: Value,
    stop_after: usize,
) {
    let whole = call(model, operation, request.clone()).unwrap();
    let mut first = interrupting(stop_after, None);
    let error = execute(Some(model), operation, &request, &mut first).unwrap_err();
    assert_eq!(error.code, "cancelled");
    let saved = first.saved.expect("cancelled work retains its prefix");
    let mut second = interrupting(usize::MAX, Some(saved));
    let resumed = execute(Some(model), operation, &request, &mut second).unwrap();
    assert_eq!(resumed, whole);
}

/// Cancel at the final boundary, which keeps every simulation, then resume
/// with cancellation already requested: only post-simulation work remains,
/// and it must stop with the simulations kept, so that a later resume still
/// matches the whole run without simulating again.
pub fn assert_cancels_after_simulating(
    model: &Arc<CompiledDocument>,
    operation: &str,
    request: Value,
) {
    let whole = call(model, operation, request.clone()).unwrap();
    let mut counting = interrupting(usize::MAX, None);
    execute(Some(model), operation, &request, &mut counting).unwrap();
    let mut first = interrupting(counting.seen, None);
    let error = execute(Some(model), operation, &request, &mut first).unwrap_err();
    assert_eq!(error.code, "cancelled");
    let mut second = interrupting(usize::MAX, first.saved);
    second.flag.store(true, std::sync::atomic::Ordering::SeqCst);
    let error = execute(Some(model), operation, &request, &mut second).unwrap_err();
    assert_eq!(error.code, "cancelled", "{operation}");
    assert_eq!(second.seen, 0, "{operation} simulated again");
    let saved = second
        .saved
        .expect("post-simulation cancellation keeps the work");
    let mut third = interrupting(usize::MAX, Some(saved));
    assert_eq!(
        execute(Some(model), operation, &request, &mut third).unwrap(),
        whole
    );
    assert_eq!(third.seen, 0, "{operation} simulated again");
}

#[test]
fn interrupted_sensitivity_resumes_to_the_uninterrupted_result() {
    assert_resumes_identically(
        &ishigami(),
        "global_sensitivity",
        ishigami_request(32, 1),
        10,
    );
    // With four workers, samples past the committed prefix finish before the
    // cancellation; at the exact budget, the resume must not be charged for them.
    let mut parallel = ishigami_request(32, 4);
    parallel["max_simulations"] = json!(32 * 5);
    assert_resumes_identically(&ishigami(), "global_sensitivity", parallel, 10);
    assert_cancels_after_simulating(&ishigami(), "global_sensitivity", ishigami_request(32, 1));
}

fn timed_run(times: &[f64]) -> Value {
    let mut request = run();
    request["regimen"]["end"] = json!({"value": times[times.len() - 1], "unit": "h"});
    request["regimen"]["observations"] = json!(times
        .iter()
        .map(|t| json!({"time": {"value": t, "unit": "h"}, "side": "post"}))
        .collect::<Vec<_>>());
    request
}

fn conjugate_request(workers: u64) -> Value {
    let normal = [1.2, 0.8, 1.5, 0.3, 1.1];
    let log = [0.4, 0.1, 0.6, 0.2, 0.3];
    let mut rows = Vec::new();
    for i in 0..5 {
        rows.push(json!({"row": i, "output": "y1", "value": {"value": normal[i], "unit": "1"}}));
        rows.push(
            json!({"row": i, "output": "y2", "value": {"value": f64::exp(log[i]), "unit": "1"}}),
        );
    }
    json!({
        "run": timed_run(&[1.0, 2.0, 3.0, 4.0, 5.0]),
        "observations": rows,
        "parameters": [
            {"name": "x1", "lower": -20.0, "upper": 20.0, "unit": "1", "distribution": {"kind": "normal", "mean": 0.0, "sd": 2.0}},
            {"name": "x2", "lower": 0.001, "upper": 1000.0, "unit": "1", "distribution": {"kind": "lognormal", "median": 1.0, "sd_log": 1.0}}
        ],
        "error": [
            {"output": "y1", "additive": 1.0},
            {"output": "y2", "model": "lognormal", "proportional": 0.5}
        ],
        "chains": 4,
        "warmup": 2000,
        "samples": 4000,
        "seed": 3,
        "workers": workers,
    })
}

#[test]
fn posterior_sampling_recovers_conjugate_normal_and_lognormal_posteriors() {
    let model = algebraic(" y1 = x1 [1]\n y2 = x2 [1]\n");
    let result = call(&model, "sample_posterior", conjugate_request(4)).unwrap();
    assert_eq!(
        result["status"],
        json!("diagnostics_passed"),
        "{}",
        result["warnings"]
    );
    // Normal prior N(0, 2^2), five observations with SD 1: precision 1/4 + 5.
    let precision = 0.25 + 5.0;
    let (mean1, sd1) = (4.9 / precision, 1.0 / f64::sqrt(precision));
    // log x2 ~ N(0, 1) prior; log observations with SD 0.5: precision 1 + 5/0.25.
    let precision = 1.0 + 20.0;
    let (log_mean2, log_sd2) = (1.6 / 0.25 / precision, 1.0 / f64::sqrt(precision));
    let summary = result["summary"].as_array().unwrap();
    let x1 = &summary[0];
    let tolerance = 5.0 * x1["mcse_mean"].as_f64().unwrap();
    assert!(
        (x1["mean"].as_f64().unwrap() - mean1).abs() < tolerance,
        "{x1}"
    );
    assert!((x1["sd"].as_f64().unwrap() / sd1 - 1.0).abs() < 0.1, "{x1}");
    // The posterior median of x2 is exp of the log-scale mean.
    let x2 = &summary[1];
    let median = x2["values"][1].as_f64().unwrap().ln();
    assert!((median - log_mean2).abs() < 0.05, "{x2} vs {log_mean2}");
    let draws: Vec<f64> = result["chain_records"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| {
            c["draws"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d[1].as_f64().unwrap().ln())
                .collect::<Vec<_>>()
        })
        .collect();
    let m = draws.iter().sum::<f64>() / draws.len() as f64;
    let sd = (draws.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (draws.len() - 1) as f64).sqrt();
    assert!((sd / log_sd2 - 1.0).abs() < 0.1, "{sd} vs {log_sd2}");
    // Predictive band brackets the posterior mean prediction; draws feed compare_regimens.
    let band = &result["posterior_predictive"]["rows"][0]["prediction_percentiles"];
    assert!(band[0].as_f64().unwrap() < mean1 && mean1 < band[2].as_f64().unwrap());
    assert_eq!(result["parameter_draws"].as_array().unwrap().len(), 1000);
    assert_eq!(result["simulations"], json!(4 * 6001));
}

#[test]
fn posterior_evaluation_failures_are_counted_and_reported() {
    // x(t) = 1 / (1 - k t) blows up at t = 1/k, so every proposal with k >= 2
    // fails to integrate to 0.5 h. Those rejections are counted per chain,
    // unlike proposals outside the prior bounds.
    let model = compile(
        "model blowup\n time_unit = h\nparameters\n k = 0.5 [1/h] identity\nstates\n x = 1 [1]\ndynamics\n d/dt(x) = k * x * x\noutputs\n y = x [1]\nend\n",
    );
    let request = json!({
        "run": timed_run(&[0.5]),
        "observations": [{"row": 0, "output": "y", "value": {"value": 1.3, "unit": "1"}}],
        "parameters": [{"name": "k", "lower": 0.1, "upper": 4.0, "unit": "1/h"}],
        "error": [{"output": "y", "additive": 1000.0}],
        "chains": 2,
        "warmup": 100,
        "samples": 100,
        "seed": 5,
    });
    let result = call(&model, "sample_posterior", request).unwrap();
    for chain in result["chain_records"].as_array().unwrap() {
        assert!(
            chain["evaluation_failures"].as_u64().unwrap() > 0,
            "{chain:.200}"
        );
    }
    assert_eq!(result["status"], json!("diagnostics_failed"));
    assert!(result["warnings"][0]
        .as_str()
        .unwrap()
        .contains("could not be evaluated"));
}

#[test]
fn posterior_summaries_survive_extreme_parameter_scales() {
    // The same posterior in units 1e-200 times smaller: the SD's square
    // underflows, so the summary must be computed on rescaled draws.
    let request = |scale: f64| {
        json!({
            "run": timed_run(&[1.0]),
            "observations": [{"row": 0, "output": "y", "value": {"value": 1.5, "unit": "1"}}],
            "parameters": [{"name": "x1", "lower": scale, "upper": 2.0 * scale, "unit": "1"}],
            "error": [{"output": "y", "additive": 0.5}],
            "chains": 2,
            "warmup": 100,
            "samples": 100,
            "seed": 9,
        })
    };
    let unit = call(
        &algebraic(" y = x1 [1]\n"),
        "sample_posterior",
        request(1.0),
    )
    .unwrap();
    let small = call(
        &algebraic(" y = 1e200 * x1 [1]\n"),
        "sample_posterior",
        request(1e-200),
    )
    .unwrap();
    for key in ["sd", "mcse_mean"] {
        let reference = unit["summary"][0][key].as_f64().unwrap();
        let scaled = small["summary"][0][key].as_f64().unwrap() / 1e-200;
        assert!(
            (scaled / reference - 1.0).abs() < 1e-9,
            "{key}: {scaled} vs {reference}"
        );
    }
}

#[test]
fn posterior_admission_bounds_dimension_and_retained_draws() {
    // Memory limits the simulation budget does not cover, refused before
    // any simulation. Coordinates are parameters plus fitted error SDs.
    let refused = |parameters: usize, fitted_outputs: usize, chains: u64, samples: u64| {
        let names: Vec<String> = (0..parameters).map(|i| format!("p{i}")).collect();
        let outputs: Vec<String> = (0..fitted_outputs.max(1))
            .map(|i| format!("y{i}"))
            .collect();
        let model = compile(&format!(
            "model wide\n time_unit = h\nparameters\n{} k = 1 [1/h] log\nstates\n a = 1 [1]\ndynamics\n d/dt(a) = -k * a\noutputs\n{}end\n",
            names.iter().map(|n| format!(" {n} = 0.5 [1] identity\n")).collect::<String>(),
            outputs.iter().map(|o| format!(" {o} = p0 [1]\n")).collect::<String>()
        ));
        let fit = json!({"initial": 1.0, "lower": 0.1, "upper": 10.0});
        let error: Vec<Value> = outputs
            .iter()
            .map(|o| {
                if fitted_outputs > 0 {
                    json!({"output": o, "additive": fit, "proportional": fit})
                } else {
                    json!({"output": o, "additive": 1.0})
                }
            })
            .collect();
        let request = json!({
            "run": timed_run(&[1.0]),
            "observations": outputs.iter().map(|o| json!({"row": 0, "output": o, "value": {"value": 1.0, "unit": "1"}})).collect::<Vec<_>>(),
            "parameters": names.iter().map(|n| json!({"name": n, "lower": 0.0, "upper": 1.0, "unit": "1"})).collect::<Vec<_>>(),
            "error": error,
            "chains": chains,
            "warmup": 100,
            "samples": samples,
            "max_simulations": 1_000_000,
        });
        let error = call(&model, "sample_posterior", request).unwrap_err();
        assert_eq!(error.code, "budget", "{}", error.message);
        error.message
    };
    assert!(refused(1, 32, 1, 100).contains("65 coordinates"));
    assert!(refused(7, 0, 16, 100_000).contains("draw values"));
}

#[test]
fn posterior_admission_checks_budget_errors_and_resumes() {
    let model = algebraic(" y1 = x1 [1]\n y2 = x2 [1]\n");
    let request = conjugate_request(1);
    let planned = plan(Some(&model), "sample_posterior", &request).unwrap();
    assert_eq!(planned["required_simulations"], json!(4 * 6001));
    let mut over = request.clone();
    over["max_simulations"] = json!(5000);
    assert_eq!(
        call(&model, "sample_posterior", over).unwrap_err().code,
        "budget"
    );
    let mut single = request.clone();
    single["error"] = json!({"additive": 1.0});
    assert!(call(&model, "sample_posterior", single)
        .unwrap_err()
        .message
        .contains("one observed output"));
    let mut nonpositive = request.clone();
    nonpositive["observations"][1]["value"]["value"] = json!(0.0);
    assert!(call(&model, "sample_posterior", nonpositive)
        .unwrap_err()
        .message
        .contains("lognormal error"));
    let mut missing = request.clone();
    missing["error"] = json!([{"output": "y1", "additive": 1.0}]);
    assert!(call(&model, "sample_posterior", missing)
        .unwrap_err()
        .message
        .contains("no error model"));
    let mut short = request;
    short["warmup"] = json!(200);
    short["samples"] = json!(200);
    short["chains"] = json!(3);
    short["posterior_predictive"] = json!(false);
    let mut parallel = short.clone();
    parallel["workers"] = json!(3);
    assert_eq!(
        call(&model, "sample_posterior", parallel.clone()).unwrap(),
        call(&model, "sample_posterior", short).unwrap()
    );
    // Every chain is in flight when the first completes and cancellation
    // stops the others; with the budget exactly the required count, the
    // resume must not be charged for their discarded work.
    parallel["max_simulations"] = json!(3 * 401);
    assert_resumes_identically(&model, "sample_posterior", parallel.clone(), 1);
    assert_cancels_after_simulating(&model, "sample_posterior", parallel);
    // The likelihood does not depend on x3, so its posterior is its
    // log-uniform prior, whose natural-scale density 1/x3 is highest at the
    // smallest value: the reported MAP draw must be the smallest sampled x3,
    // not the centre of the sampler's logit scale.
    let flat = json!({
        "run": timed_run(&[1.0]),
        "observations": [{"row": 0, "output": "y1", "value": {"value": 0.5, "unit": "1"}}],
        "parameters": [{"name": "x3", "lower": 0.1, "upper": 10.0, "unit": "1", "distribution": {"kind": "log_uniform"}}],
        "error": {"additive": 1.0},
        "chains": 2, "warmup": 100, "samples": 200, "seed": 9, "posterior_predictive": false,
    });
    let result = call(&model, "sample_posterior", flat).unwrap();
    let smallest = result["chain_records"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| {
            c["draws"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d[0].as_f64().unwrap())
        })
        .fold(f64::INFINITY, f64::min);
    assert_eq!(
        result["maximum_a_posteriori_draw"]["values"][0]
            .as_f64()
            .unwrap(),
        smallest
    );
}

fn population_request(workers: u64) -> Value {
    json!({
        "run": run(),
        "parameters": [uniform("x1", 0.0, 1.0), uniform("x2", 0.0, 1.0)],
        "readouts": [{"output": "y", "row": 0, "name": "sum"}],
        "constraints": [{"readout": "sum", "upper": 0.5}],
        "count": 200,
        "max_candidates": 4000,
        "seed": 21,
        "workers": workers,
    })
}

#[test]
fn plausible_patients_follow_the_constrained_distribution() {
    // x1, x2 ~ U(0, 1) and x1 + x2 <= 0.5: probability 1/8, E[x1 | plausible] = 1/6.
    let model = algebraic(" y = x1 + x2 [1]\n");
    let result = call(&model, "virtual_population", population_request(4)).unwrap();
    assert_eq!(result["status"], json!("complete"));
    let patients = result["virtual_patients"].as_array().unwrap();
    assert_eq!(patients.len(), 200);
    let rate = result["acceptance_rate"].as_f64().unwrap();
    assert!((rate - 0.125).abs() < 0.03, "{rate}");
    let x1: Vec<f64> = patients
        .iter()
        .map(|p| p["parameters"]["x1"]["value"].as_f64().unwrap())
        .collect();
    assert!(patients
        .iter()
        .all(|p| p["readouts"]["sum"].as_f64().unwrap() <= 0.5));
    let mean = x1.iter().sum::<f64>() / x1.len() as f64;
    // SD of x1 given the triangle is sqrt(1/72); five standard errors.
    assert!(
        (mean - 1.0 / 6.0).abs() < 5.0 * (1.0f64 / 72.0).sqrt() / (200f64).sqrt(),
        "{mean}"
    );
    assert_eq!(result["parameter_draws"].as_array().unwrap().len(), 200);
    let evaluated = result["candidates_evaluated"].as_u64().unwrap();
    assert_eq!(evaluated % 32, 0);
    assert_eq!(result["simulations"].as_u64().unwrap(), evaluated);
    // Plausible candidates past `count` in the last batch are not rejections.
    let surplus = result["surplus_plausible"].as_u64().unwrap();
    assert!(surplus < 32);
    assert_eq!(rate, (200 + surplus) as f64 / evaluated as f64);
    // The draws define the subjects of a regimen comparison without omega:
    // each subject's constant output is the sum of one plausible draw.
    let mut comparison = json!({
        "regimens": [{"label": "base", "run": timed_run(&[0.25, 0.5, 1.0])}],
        "parameters": [{"name": "x1", "value": 0.5, "unit": "1"}, {"name": "x2", "value": 0.5, "unit": "1"}],
        "parameter_draws": result["parameter_draws"],
        "output": "y",
        "subjects": 10,
    });
    plan(Some(&model), "compare_regimens", &comparison).unwrap();
    let compared = call(&model, "compare_regimens", comparison.clone()).unwrap();
    assert_eq!(compared["variability"], json!("parameter_draws_only"));
    let sums: Vec<f64> = patients
        .iter()
        .map(|p| p["readouts"]["sum"].as_f64().unwrap())
        .collect();
    let subjects = compared["regimens"]["base"]["subject_metrics"]
        .as_array()
        .unwrap();
    assert_eq!(subjects.len(), 10);
    for subject in subjects {
        let endpoint = subject["endpoint"].as_f64().unwrap();
        assert!(
            sums.iter().any(|s| (s - endpoint).abs() <= 1e-9),
            "{endpoint}"
        );
    }
    // Nominal values only name the parameters; a tiny one is no bound.
    let mut tiny = comparison.clone();
    tiny["parameters"][1]["value"] = json!(1e-16);
    plan(Some(&model), "compare_regimens", &tiny).unwrap();
    call(&model, "compare_regimens", tiny).unwrap();
    // A nominal value outside a logit parameter's domain is not bound
    // when every subject takes a draw.
    let fraction = compile("model fraction\n time_unit = h\nparameters\n f = 0.5 [1] logit\n k = 1 [1/h] log\nstates\n a = 1 [1]\ndynamics\n d/dt(a) = -k * a\noutputs\n y = f [1]\nend\n");
    let logit = json!({
        "regimens": [{"label": "base", "run": timed_run(&[0.5, 1.0])}],
        "parameters": [{"name": "f", "value": 1.0, "unit": "1"}],
        "parameter_draws": [{"f": {"value": 0.3, "unit": "1"}}],
        "output": "y",
        "subjects": 2,
    });
    plan(Some(&fraction), "compare_regimens", &logit).unwrap();
    call(&fraction, "compare_regimens", logit).unwrap();
    comparison["random_effects"] = json!(["x1"]);
    for refused in [
        plan(Some(&model), "compare_regimens", &comparison).unwrap_err(),
        call(&model, "compare_regimens", comparison).unwrap_err(),
    ] {
        assert_eq!(refused.message, "random_effects requires omega");
    }
    let serial = call(&model, "virtual_population", population_request(1)).unwrap();
    assert_eq!(serial, result);
}

#[test]
fn population_reports_shortfalls_and_failures_and_resumes() {
    let model = algebraic(" y = log(x1) + x2 [1]\n");
    let mut strict = population_request(1);
    strict["parameters"][0] = uniform("x1", -0.1, 1.0);
    strict["constraints"] = json!([{"readout": "sum", "lower": -0.2, "upper": 0.0}]);
    strict["max_candidates"] = json!(320);
    let result = call(&model, "virtual_population", strict.clone()).unwrap();
    assert_eq!(result["status"], json!("candidate_limit"));
    assert!(result["simulation_failures"].as_u64().unwrap() > 0);
    assert!(result["warnings"]
        .to_string()
        .contains("conditioned on simulating"));
    assert!(result["interpretation"]
        .as_str()
        .unwrap()
        .contains("simulating successfully"));
    // Constraint rejections are keyed by readout only; failures stay apart.
    let reasons: Vec<&String> = result["rejected"].as_object().unwrap().keys().collect();
    assert_eq!(reasons, ["sum"]);
    // A candidate that fails two constraints counts against both, whatever
    // their order.
    let mut both = population_request(1);
    both["readouts"] = json!([{"output": "y", "row": 0, "name": "sum"}, {"output": "z", "row": 0, "name": "first"}]);
    both["constraints"] =
        json!([{"readout": "sum", "upper": -1.0}, {"readout": "first", "upper": -1.0}]);
    both["count"] = json!(10);
    both["max_candidates"] = json!(64);
    let two = algebraic(" y = x1 + x2 [1]\n z = x1 [1]\n");
    let rejected = call(&two, "virtual_population", both).unwrap()["rejected"].clone();
    assert_eq!(rejected, json!({"sum": 64, "first": 64}));
    assert!(result["warnings"][0]
        .as_str()
        .unwrap()
        .contains("plausible patients"));
    assert!(
        plan(Some(&model), "virtual_population", &strict).unwrap()["required_simulations"]
            .is_null()
    );
    let mut over = population_request(1);
    over["max_simulations"] = json!(1000);
    assert_eq!(
        call(&model, "virtual_population", over).unwrap_err().code,
        "budget"
    );
    assert_resumes_identically(
        &algebraic(" y = x1 + x2 [1]\n"),
        "virtual_population",
        population_request(1),
        2,
    );
}

#[test]
fn calibration_matches_target_moments_on_linear_and_log_scales() {
    let model = algebraic(" y = x1 [1]\n z = x2 [1]\n");
    let request = json!({
        "run": run(),
        "parameters": [uniform("x1", 0.0, 1.0), {"name": "x2", "lower": 0.1, "upper": 10.0, "unit": "1", "distribution": {"kind": "log_uniform"}}],
        "readouts": [{"output": "y", "row": 0}, {"output": "z", "row": 0}],
        "count": 500,
        "calibration": {"targets": [
            {"readout": "y[0]", "mean": 0.4, "sd": 0.2},
            {"readout": "z[0]", "mean": 0.5, "sd": 0.6, "scale": "log"}
        ]},
    });
    let result = call(&model, "virtual_population", request.clone()).unwrap();
    let calibration = &result["calibration"];
    assert_eq!(calibration["status"], json!("attained"), "{calibration}");
    assert_cancels_after_simulating(&model, "virtual_population", request.clone());
    // A target mean outside every plausible value cannot be attained: the
    // draws are the uncalibrated population, each patient once.
    let mut outside = request.clone();
    outside["calibration"]["targets"][0]["mean"] = json!(1.5);
    let result = call(&model, "virtual_population", outside).unwrap();
    assert_eq!(result["calibration"]["status"], json!("not_attained"));
    assert_eq!(
        result["calibration"]["parameter_draws"],
        json!("uncalibrated")
    );
    assert_eq!(result["calibration"]["parameter_draws_unique"], json!(500));
    let draws: std::collections::BTreeSet<String> = result["parameter_draws"]
        .as_array()
        .unwrap()
        .iter()
        .map(Value::to_string)
        .collect();
    assert_eq!(draws.len(), 500);
    // The same calibration in units of 1e200, where squared deviations
    // overflow: reported SDs stay representable and match the target.
    let huge = algebraic(" y = 1e200 * x1 [1]\n z = x2 [1]\n");
    let mut scaled = request.clone();
    scaled["calibration"]["targets"][0]["mean"] = json!(0.4e200);
    scaled["calibration"]["targets"][0]["sd"] = json!(0.2e200);
    let result = call(&huge, "virtual_population", scaled).unwrap();
    let target = &result["calibration"]["targets"][0];
    assert_eq!(result["calibration"]["status"], json!("attained"));
    assert!(
        (target["weighted_sd"].as_f64().unwrap() / 0.2e200 - 1.0).abs() < 1e-6,
        "{target}"
    );
    assert!(target["unweighted_sd"].as_f64().unwrap() > 0.0, "{target}");
    assert!(
        result["summary"]["y[0]"]["sd"].as_f64().unwrap() > 0.0,
        "{}",
        result["summary"]
    );
    // A supplied scale must name one; it does not default to linear.
    let mut unnamed = request;
    unnamed["calibration"]["targets"][1]["scale"] = json!(true);
    assert!(call(&model, "virtual_population", unnamed)
        .unwrap_err()
        .message
        .contains("scale must be linear or log"));
    for target in calibration["targets"].as_array().unwrap() {
        assert!(
            (target["weighted_mean"].as_f64().unwrap() - target["target_mean"].as_f64().unwrap())
                .abs()
                < 1e-6
        );
        assert!(
            (target["weighted_sd"].as_f64().unwrap() - target["target_sd"].as_f64().unwrap()).abs()
                < 1e-6
        );
    }
    let weights: f64 = result["virtual_patients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["weight"].as_f64().unwrap())
        .sum();
    assert!((weights - 1.0).abs() < 1e-9);
    // The resample is unweighted and follows the target mean of y.
    let draws = result["parameter_draws"].as_array().unwrap();
    let mean = draws
        .iter()
        .map(|d| d["x1"]["value"].as_f64().unwrap())
        .sum::<f64>()
        / draws.len() as f64;
    assert!((mean - 0.4).abs() < 0.03, "{mean}");
}
