//! Variance-based global sensitivity analysis: Sobol indices and PRCC.
//!
//! Inputs are independent bounded distributions. Each base sample draws two
//! independent points `A` and `B` from its own random substream and evaluates
//! the model at `A`, `B` and every `AB_i` (`A` with parameter `i` taken from
//! `B`); second-order indices add every `BA_i`. One base sample therefore
//! costs `d + 2` simulations, or `2d + 2` with second-order indices.
//!
//! With readouts centered on the mean of `f(A)` and `f(B)` and `V` their
//! population variance, the estimators are
//!
//! - first order (Saltelli et al., 2010): `S_i = mean(f(B) (f(AB_i) - f(A))) / V`;
//! - total order (Jansen, 1999): `ST_i = mean((f(A) - f(AB_i))^2) / (2V)`;
//! - second order (Saltelli, 2002):
//!   `S_ij = mean(f(BA_i) f(AB_j) - f(A) f(B)) / V - S_i - S_j`.
//!
//! Intervals are percentile bootstraps over base samples. Partial rank
//! correlation coefficients use the `2N` points of `A` and `B` and cost no
//! further simulation.
use super::common::*;
use super::control::{after_simulating, boundary, Control};
use super::distributions::{self, Distribution};
use super::planning::OperationPlan;
use super::readouts::{self, Readout};
use super::rng::{substream, RANDOM_STREAM};
use super::stats::{average_ranks as ranks, ndtr};
use crate::document::CompiledDocument;
use serde_json::{json, Value};
use std::sync::Arc;

pub const OPERATION: &str = "global_sensitivity";

pub const GSA_ARGUMENTS: [&str; 11] = [
    "run",
    "parameters",
    "readouts",
    "base_samples",
    "second_order",
    "bootstrap",
    "confidence",
    "seed",
    "workers",
    "max_simulations",
    "max_failure_fraction",
];

pub const DEFAULT_MAX_SIMULATIONS: u64 = 100_000;
/// Largest estimator workload after the simulations: (bootstrap + 1) x base
/// samples x readouts x index terms, which max_simulations does not bound.
const MAX_ESTIMATION_WORK: u64 = 1_000_000_000;

/// Admitted global sensitivity request.
pub(super) struct Gsa {
    distributions: Vec<Distribution>,
    readouts: Vec<Readout>,
    run: Value,
    base_samples: usize,
    second_order: bool,
    bootstrap: usize,
    confidence: f64,
    seed: u64,
    workers: usize,
    max_simulations: u64,
    allowed_failures: usize,
    prepared: Value,
}

impl Gsa {
    fn per_sample(&self) -> usize {
        let d = self.distributions.len();
        if self.second_order {
            2 * d + 2
        } else {
            d + 2
        }
    }
    fn required(&self) -> u64 {
        (self.base_samples * self.per_sample()) as u64
    }
}

pub(super) fn admit(model: &Arc<CompiledDocument>, arguments: &Value) -> Result<Gsa> {
    let args = Arguments::new(arguments, &GSA_ARGUMENTS)?;
    let distributions = distributions::parse(args.required("parameters")?, false)?;
    let mut readouts = readouts::parse(args.required("readouts")?)?;
    let run = args.required("run")?.clone();
    let specs: Vec<Spec> = distributions.iter().map(|d| d.spec.clone()).collect();
    let (prepared, grid) = super::planning::prepare_with_rows(
        model,
        &super::planning::Embedded {
            pointer: "/arguments/run".into(),
            run: &run,
            observations: None,
        },
        &specs,
        None,
    )?;
    readouts::admit(&mut readouts, &prepared, &grid)?;
    let base_samples = args.int("base_samples", 512, 16, 65_536)? as usize;
    let bootstrap = args.int("bootstrap", 200, 0, 2000)? as usize;
    let confidence = args.float("confidence", 0.95)?;
    if !(0.5..1.0).contains(&confidence) {
        return fail("confidence must be in [0.5, 1)");
    }
    let max_failure_fraction = args.float("max_failure_fraction", 0.0)?;
    if !(0.0..=0.5).contains(&max_failure_fraction) {
        return fail("max_failure_fraction must be in [0, 0.5]");
    }
    let gsa = Gsa {
        distributions,
        readouts,
        run,
        base_samples,
        second_order: args.boolean("second_order", false)?,
        bootstrap,
        confidence,
        seed: args.int("seed", 1009, 0, MAX_SEED)?,
        workers: args.int("workers", 1, 1, 8)? as usize,
        max_simulations: args.int("max_simulations", DEFAULT_MAX_SIMULATIONS, 1, 1_000_000)?,
        allowed_failures: allowed_failures(max_failure_fraction, base_samples),
        prepared,
    };
    if gsa.base_samples - gsa.allowed_failures < 16 {
        return fail("max_failure_fraction must leave at least 16 base samples");
    }
    if gsa.distributions.len() < 2 && gsa.second_order {
        return fail("second-order indices need at least two parameters");
    }
    // In u64: usize is 32 bits on WebAssembly, where this product wraps.
    let d = gsa.distributions.len() as u64;
    let terms = 2 * d + if gsa.second_order { d * (d - 1) / 2 } else { 0 };
    let work = (gsa.bootstrap as u64 + 1)
        .saturating_mul(gsa.base_samples as u64)
        .saturating_mul(gsa.readouts.len() as u64)
        .saturating_mul(terms);
    if work > MAX_ESTIMATION_WORK {
        return fail_code(
            format!(
                "{OPERATION} would need {work} estimator evaluations ((bootstrap + 1) x base samples x readouts x index terms), more than {MAX_ESTIMATION_WORK}; reduce bootstrap, base_samples, readouts or second_order"
            ),
            "budget",
        );
    }
    if gsa.required() > gsa.max_simulations {
        return fail_code(
            format!(
                "{OPERATION} needs exactly {} simulations ({} base samples x {} per sample), more than max_simulations {}",
                gsa.required(),
                gsa.base_samples,
                gsa.per_sample(),
                gsa.max_simulations
            ),
            "budget",
        );
    }
    Ok(gsa)
}

/// Largest failure count k with k / n <= fraction, decided by the ratio the
/// user stated rather than a rounded product (0.29 x 100 is 28.999...).
fn allowed_failures(fraction: f64, n: usize) -> usize {
    let mut k = (fraction * n as f64).floor() as usize;
    while k < n && (k + 1) as f64 / n as f64 <= fraction {
        k += 1;
    }
    while k > 0 && k as f64 / n as f64 > fraction {
        k -= 1;
    }
    k
}

pub(super) fn plan(model: &Arc<CompiledDocument>, arguments: &Value) -> Result<OperationPlan> {
    let gsa = admit(model, arguments)?;
    Ok(OperationPlan {
        stochastic: true,
        max_simulations: gsa.max_simulations,
        required: Some(gsa.required()),
        controls: json!({
            "seed": gsa.seed,
            "workers": gsa.workers,
            "base_samples": gsa.base_samples,
            "second_order": gsa.second_order,
            "bootstrap": gsa.bootstrap,
            "simulations_per_sample": gsa.per_sample(),
        }),
        parameters: gsa
            .distributions
            .iter()
            .map(Distribution::describe)
            .collect(),
        readouts: gsa.readouts.iter().map(Readout::describe).collect(),
        runs: vec![gsa.prepared],
    })
}

/// Simulations charged by retained samples, as recorded in each sample.
fn charged(units: &[Unit]) -> u64 {
    units
        .iter()
        .map(|u| u.record["simulations"].as_u64().unwrap_or(0))
        .sum()
}

/// Readout rows of one base sample, in the order A, B, AB_1..AB_d, BA_1..BA_d.
#[derive(Clone)]
struct Unit {
    rows: Option<Vec<Vec<f64>>>,
    record: Value,
}

/// Indices of one readout from selected base samples.
#[derive(Clone, Debug)]
pub(super) struct Indices {
    pub mean: f64,
    pub variance: f64,
    pub first: Vec<f64>,
    pub total: Vec<f64>,
    /// Pairs `(i, j)` with `i < j`, in row-major order.
    pub second: Vec<f64>,
}

/// Estimate the indices of one readout from base samples `selected`.
///
/// `fab[i][k]` is the readout at `AB_i` of base sample `k`; `fba` is empty
/// unless second-order indices are requested. Returns `None` when the
/// readout has no variance over the selected samples.
pub(super) fn estimate(
    fa: &[f64],
    fb: &[f64],
    fab: &[Vec<f64>],
    fba: &[Vec<f64>],
    selected: &[usize],
) -> Option<Indices> {
    let n = selected.len() as f64;
    let d = fab.len();
    // Test constancy exactly, over A and B, which supply the variance:
    // roundoff in the summed mean would give a constant readout a small
    // positive variance, and if only hybrids vary the indices are undefined
    // rather than a ratio over roundoff.
    let first_value = fa[*selected.first()?];
    if selected
        .iter()
        .all(|&k| fa[k] == first_value && fb[k] == first_value)
    {
        return None;
    }
    // Every term below is centred, so the indices do not change under
    // y -> (y - shift) / scale. Estimate on a unit scale so readouts near
    // 1e-200 or 1e155 neither underflow nor overflow when squared; the mean
    // and variance are converted back to output units.
    let all = || {
        selected.iter().flat_map(|&k| {
            [fa[k], fb[k]]
                .into_iter()
                .chain(fab.iter().map(move |c| c[k]))
                .chain(fba.iter().map(move |c| c[k]))
        })
    };
    let largest = |values: &mut dyn Iterator<Item = f64>| {
        values.fold(0.0_f64, |a, v| {
            if a.is_nan() || v.is_nan() {
                f64::NAN
            } else {
                a.max(v.abs())
            }
        })
    };
    // First divide by a power of two near the largest magnitude: exact, and
    // it keeps the shift below from overflowing for values near the
    // floating-point limit (for example +-1.7e308).
    let magnitude = largest(&mut all());
    if !(magnitude.is_finite() && magnitude > 0.0) {
        return None;
    }
    let coarse = super::stats::binary_scale(magnitude);
    let shift = first_value / coarse;
    let scale = largest(&mut all().map(|v| v / coarse - shift));
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    let unit = |v: f64| (v / coarse - shift) / scale;
    let mean = selected
        .iter()
        .map(|&k| unit(fa[k]) + unit(fb[k]))
        .sum::<f64>()
        / (2.0 * n);
    let variance = selected
        .iter()
        .map(|&k| (unit(fa[k]) - mean).powi(2) + (unit(fb[k]) - mean).powi(2))
        .sum::<f64>()
        / (2.0 * n);
    if !(variance.is_finite() && variance > 0.0) {
        return None;
    }
    let a = |k: usize| unit(fa[k]) - mean;
    let b = |k: usize| unit(fb[k]) - mean;
    let mut first = Vec::with_capacity(d);
    let mut total = Vec::with_capacity(d);
    for column in fab {
        let mut s = 0.0;
        let mut t = 0.0;
        for &k in selected {
            let ab = unit(column[k]) - mean;
            s += b(k) * (ab - a(k));
            t += (a(k) - ab).powi(2);
        }
        first.push(s / n / variance);
        total.push(t / (2.0 * n) / variance);
    }
    let mut second = Vec::new();
    if !fba.is_empty() {
        for i in 0..d {
            for j in i + 1..d {
                let v = selected
                    .iter()
                    .map(|&k| (unit(fba[i][k]) - mean) * (unit(fab[j][k]) - mean) - a(k) * b(k))
                    .sum::<f64>()
                    / n
                    / variance;
                second.push(v - first[i] - first[j]);
            }
        }
    }
    Some(Indices {
        // In output units; either may be unrepresentable (non-finite or
        // zero) even though the indices are defined.
        mean: (shift + mean * scale) * coarse,
        variance: variance * scale * scale * coarse * coarse,
        first,
        total,
        second,
    })
}

/// Partial rank correlation of each column of `x` with `y`, controlling for
/// the other columns, with a two-sided Fisher-z p-value. `None` for a
/// constant column or readout; an entry is `None` when the other columns
/// determine the readout's or the column's ranks, so the coefficient is
/// undefined.
pub(super) fn prcc(x: &[Vec<f64>], y: &[f64]) -> Option<Vec<Option<(f64, f64)>>> {
    let n = y.len();
    let d = x.first()?.len();
    if n < d + 4 {
        return None;
    }
    let mut columns: Vec<Vec<f64>> = (0..d)
        .map(|j| ranks(&x.iter().map(|row| row[j]).collect::<Vec<_>>()))
        .collect();
    columns.push(ranks(y));
    for column in &mut columns {
        let mean = column.iter().sum::<f64>() / n as f64;
        let norm = column
            .iter()
            .map(|v| (v - mean).powi(2))
            .sum::<f64>()
            .sqrt();
        if !(norm > 0.0) {
            return None;
        }
        for v in column.iter_mut() {
            *v = (*v - mean) / norm;
        }
    }
    let m = d + 1;
    let correlation: super::linalg::Matrix = (0..m)
        .map(|i| {
            (0..m)
                .map(|j| columns[i].iter().zip(&columns[j]).map(|(a, b)| a * b).sum())
                .collect()
        })
        .collect();
    let freedom = n as f64 - 3.0 - (d as f64 - 1.0);
    // Partial correlation of column i and the readout given the other
    // columns S, from the Schur complement: only the inputs' correlation
    // matrix R_SS is inverted, so a readout whose ranks equal one column's
    // still has a coefficient (of magnitude one).
    let mut values = Vec::with_capacity(d);
    for i in 0..d {
        let rest: Vec<usize> = (0..d).filter(|&j| j != i).collect();
        let inverse = if rest.is_empty() {
            Vec::new()
        } else {
            super::linalg::inverse_spd(
                &rest
                    .iter()
                    .map(|&a| rest.iter().map(|&b| correlation[a][b]).collect())
                    .collect(),
            )?
        };
        // Conditional covariance of a and b given S.
        let conditional = |a: usize, b: usize| {
            let mut value = correlation[a][b];
            for (p, &s) in rest.iter().enumerate() {
                for (q, &t) in rest.iter().enumerate() {
                    value -= correlation[a][s] * inverse[p][q] * correlation[t][b];
                }
            }
            value
        };
        let (xx, yy) = (conditional(i, d), conditional(d, d));
        let ii = conditional(i, i);
        // Residual variance shares of rank 1e-12 or less are rounding of an
        // exact dependence on the other columns.
        values.push((ii > 1e-12 && yy > 1e-12).then(|| {
            let r = (xx / (ii * yy).sqrt()).clamp(-1.0, 1.0);
            let z = r.clamp(-1.0 + 1e-15, 1.0 - 1e-15).atanh() * freedom.sqrt();
            (r, 2.0 * ndtr(-z.abs()))
        }));
    }
    Some(values)
}

/// Run the Sobol analysis; see the module documentation.
pub fn global_sensitivity(
    model: &Arc<CompiledDocument>,
    arguments: &Value,
    control: &mut dyn Control,
) -> Result<Value> {
    let gsa = admit(model, arguments)?;
    let d = gsa.distributions.len();
    let n = gsa.base_samples;
    let specs: Vec<Spec> = gsa.distributions.iter().map(|x| x.spec.clone()).collect();
    let budget = Budget::new(gsa.max_simulations, control.cancel_flag())?;
    let mut context_inputs = arguments.clone();
    context_inputs
        .as_object_mut()
        .expect("object")
        .remove("workers");
    context_inputs["seed"] = json!(gsa.seed.to_string());
    let request_identity = identity(model, &context_inputs)?;
    let context = json!({"request": request_identity, "build": build_identity(), "random_stream": RANDOM_STREAM});
    let point = |stream: &mut super::rng::Stream| -> Vec<f64> {
        gsa.distributions
            .iter()
            .map(|x| x.quantile(stream.uniform()))
            .collect()
    };
    let draw = |k: usize| -> (Vec<f64>, Vec<f64>, String) {
        let mut unit = substream(gsa.seed, OPERATION, k as u64);
        let a = point(&mut unit.stream);
        let b = point(&mut unit.stream);
        (a, b, unit.id)
    };
    let mut completed: Vec<Unit> = Vec::new();
    if let Some(saved) = control.start(OPERATION, &context)? {
        let invalid = |m: &str| AnalysisError::new("checkpoint", m.to_string());
        let Some(units) = saved.get("units").and_then(Value::as_array) else {
            return Err(invalid("global sensitivity checkpoint state is incomplete"));
        };
        if units.len() > n {
            return Err(invalid(
                "global sensitivity checkpoint has too many samples",
            ));
        }
        for (k, unit) in units.iter().enumerate() {
            let record = unit.get("record").cloned().unwrap_or(Value::Null);
            let rows = unit.get("rows").filter(|v| !v.is_null());
            let ok = record.get("sample").and_then(Value::as_u64) == Some(k as u64)
                && record.get("stream_id").and_then(Value::as_str) == Some(draw(k).2.as_str());
            if !ok {
                return Err(invalid(
                    "global sensitivity checkpoint sample identity differs",
                ));
            }
            let rows = match rows {
                None => None,
                Some(rows) => {
                    let rows = matrix(rows, "checkpoint rows")
                        .map_err(|_| invalid("global sensitivity checkpoint rows are invalid"))?;
                    if rows.len() != gsa.per_sample()
                        || rows.iter().any(|r| r.len() != gsa.readouts.len())
                    {
                        return Err(invalid("global sensitivity checkpoint rows are invalid"));
                    }
                    Some(rows)
                }
            };
            if rows.is_none() != (record.get("status").and_then(Value::as_str) == Some("failed"))
                || record.get("simulations").and_then(Value::as_u64).is_none()
            {
                return Err(invalid("global sensitivity checkpoint records are invalid"));
            }
            completed.push(Unit { rows, record });
        }
        if saved.get("simulations").and_then(Value::as_u64) != Some(charged(&completed)) {
            return Err(invalid(
                "global sensitivity checkpoint simulation count differs from its samples",
            ));
        }
        budget.restore(saved.get("simulations"))?;
    }
    let execute = |k: usize| -> Result<Unit> {
        let (a, b, stream_id) = draw(k);
        let mut points = vec![a.clone(), b.clone()];
        for i in 0..d {
            let mut ab = a.clone();
            ab[i] = b[i];
            points.push(ab);
        }
        if gsa.second_order {
            for i in 0..d {
                let mut ba = b.clone();
                ba[i] = a[i];
                points.push(ba);
            }
        }
        let mut record =
            json!({"sample": k, "stream_id": stream_id, "status": "complete", "simulations": 0});
        let mut rows = Vec::with_capacity(points.len());
        for values in &points {
            let attempt = (|| -> Result<Vec<f64>> {
                let bound: Vec<(&Spec, f64)> = specs.iter().zip(values.iter().copied()).collect();
                let request = bind(&gsa.run, &bound)?;
                record["simulations"] = json!(record["simulations"].as_u64().unwrap() + 1);
                let result = budget.run(model, &request)?;
                readouts::evaluate(&gsa.readouts, &result)
            })();
            match attempt {
                Ok(row) => rows.push(row),
                Err(error) if sampled_trial_failure(&error) => {
                    record["status"] = json!("failed");
                    record["code"] = json!(error.code);
                    record["message"] = json!(error.message);
                    record["parameters"] = scalar_parameters(&specs, values);
                    return Ok(Unit { rows: None, record });
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Unit {
            rows: Some(rows),
            record,
        })
    };
    // A checkpoint charges only the samples it keeps. Samples interrupted by
    // cancellation, or finished beyond the committed prefix by other workers,
    // rerun on resume with the same draws; charging them too would make a
    // resumed request exceed the budget it was admitted under.
    let checkpoint_state = |completed: &[Unit]| -> Value {
        json!({
            "units": completed.iter().map(|u| json!({"rows": u.rows, "record": u.record})).collect::<Vec<_>>(),
            "simulations": charged(completed),
        })
    };
    let start = completed.len();
    let allowed = gsa.allowed_failures;
    let mut failed = completed.iter().filter(|u| u.rows.is_none()).count();
    let outcome = super::work::ordered((start..n).collect(), gsa.workers, &execute, &mut |unit| {
        failed += usize::from(unit.rows.is_none());
        completed.push(unit);
        if failed > allowed {
            let last = &completed.last().expect("pushed").record;
            return fail_code(
                    format!(
                        "{failed} base samples failed, more than the {allowed} allowed by max_failure_fraction; latest failure at sample {}: {}",
                        last["sample"], last["message"].as_str().unwrap_or("")
                    ),
                    last["code"].as_str().unwrap_or("domain"),
                );
        }
        let done = completed.len();
        boundary(
            control,
            OPERATION,
            done,
            n,
            budget.used(),
            budget.maximum,
            done == n,
            || checkpoint_state(&completed),
        )
    });
    if let Err(error) = outcome {
        if error.code == "cancelled" || error.code == "budget" {
            control.retain(checkpoint_state(&completed))?;
        }
        return Err(error);
    }
    let ok: Vec<&Vec<Vec<f64>>> = completed.iter().filter_map(|u| u.rows.as_ref()).collect();
    let failures: Vec<&Value> = completed
        .iter()
        .filter(|u| u.rows.is_none())
        .map(|u| &u.record)
        .collect();
    let m = ok.len();
    if m < 16 {
        return fail_code(
            "fewer than 16 base samples succeeded; the indices cannot be estimated",
            "domain",
        );
    }
    let all: Vec<usize> = (0..m).collect();
    // Each bootstrap resample is regenerated from its own substream when
    // needed, so at most one is held at a time.
    let resample = |b: usize| -> Vec<usize> {
        let mut stream = substream(gsa.seed, "global_sensitivity.bootstrap", b as u64).stream;
        (0..m).map(|_| stream.below(m as u64) as usize).collect()
    };
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    let pairs: Vec<(usize, usize)> = (0..d)
        .flat_map(|i| (i + 1..d).map(move |j| (i, j)))
        .collect();
    // Points of A and B for PRCC, in base-sample order.
    let successful_points: Vec<(Vec<f64>, Vec<f64>)> = completed
        .iter()
        .enumerate()
        .filter(|(_, u)| u.rows.is_some())
        .map(|(k, _)| {
            let (a, b, _) = draw(k);
            (a, b)
        })
        .collect();
    let mut x = Vec::with_capacity(2 * m);
    for (a, _) in &successful_points {
        x.push(a.clone());
    }
    for (_, b) in &successful_points {
        x.push(b.clone());
    }
    let mut warnings: Vec<String> = Vec::new();
    if !failures.is_empty() {
        warnings.push(format!(
            "{} of {} base samples failed and were excluded; the retained samples are no longer draws from the declared distributions, so the indices are exploratory and are not a Sobol decomposition of them",
            failures.len(),
            completed.len()
        ));
    }
    let mut records = Vec::new();
    for (r, readout) in gsa.readouts.iter().enumerate() {
        // Estimation runs after the last simulation boundary; keep the
        // samples if cancelled here.
        after_simulating(&budget, control, || checkpoint_state(&completed))?;
        let column = |row: usize| -> Vec<f64> { ok.iter().map(|rows| rows[row][r]).collect() };
        let fa = column(0);
        let fb = column(1);
        let fab: Vec<Vec<f64>> = (0..d).map(|i| column(2 + i)).collect();
        let fba: Vec<Vec<f64>> = if gsa.second_order {
            (0..d).map(|i| column(2 + d + i)).collect()
        } else {
            Vec::new()
        };
        let mut record = readout.describe();
        let Some(point) = estimate(&fa, &fb, &fab, &fba, &all) else {
            let constant = fa.iter().chain(&fb).all(|v| *v == fa[0]);
            record["variance"] = if constant { json!(0.0) } else { Value::Null };
            record["first_order"] = Value::Null;
            record["total_order"] = Value::Null;
            record["prcc"] = Value::Null;
            let whole_design = constant && fab.iter().chain(&fba).flatten().all(|v| *v == fa[0]);
            warnings.push(if whole_design {
                format!(
                    "readout {} does not vary over the sampled parameters; its indices are undefined",
                    readout.name
                )
            } else if constant {
                format!(
                    "readout {} has zero variance over the base samples (A and B) although some hybrid samples differ; its indices are undefined, so increase base_samples",
                    readout.name
                )
            } else {
                format!(
                    "readout {} spans values whose differences are not finite floating-point numbers; its indices could not be computed",
                    readout.name
                )
            });
            records.push(record);
            continue;
        };
        // Bootstrapping runs after the last simulation boundary; poll
        // cancellation per replicate and keep the complete simulations so a
        // resume reruns none of them.
        let mut replicates: Vec<Indices> = Vec::with_capacity(gsa.bootstrap);
        for b in 0..gsa.bootstrap {
            after_simulating(&budget, control, || checkpoint_state(&completed))?;
            replicates.extend(estimate(&fa, &fb, &fab, &fba, &resample(b)));
        }
        // A resample can omit every sample that varies, leaving its indices
        // undefined; such replicates are dropped and counted.
        record["bootstrap_replicates"] = json!(replicates.len());
        if replicates.len() < gsa.bootstrap {
            let dropped = gsa.bootstrap - replicates.len();
            if 10 * dropped > gsa.bootstrap {
                warnings.push(format!(
                    "{dropped} of {} bootstrap resamples of readout {} had undefined indices, so its intervals are omitted; increase base_samples",
                    gsa.bootstrap, readout.name
                ));
                replicates.clear();
            } else {
                warnings.push(format!(
                    "{dropped} of {} bootstrap resamples of readout {} had undefined indices and were dropped from its intervals",
                    gsa.bootstrap, readout.name
                ));
            }
        }
        let alpha = (1.0 - gsa.confidence) / 2.0;
        let mut entries = |family: Family, label: &dyn Fn(usize) -> Value| -> Vec<Value> {
            family
                .of(&point)
                .iter()
                .enumerate()
                .map(|(i, estimate)| {
                    let mut entry = label(i);
                    entry["estimate"] = json!(estimate);
                    entry["interval"] = Value::Null;
                    if !replicates.is_empty() {
                        let mut values: Vec<f64> =
                            replicates.iter().map(|rep| family.of(rep)[i]).collect();
                        values.sort_by(f64::total_cmp);
                        let q = super::stats::quantiles_sorted(&values, &[alpha, 1.0 - alpha]);
                        if family != Family::Second && q[1] - q[0] > 0.1 {
                            warnings.push(format!(
                                "{} index of {} for {} has an interval wider than 0.1 ({:.3}..{:.3}); increase base_samples",
                                family.label(), entry_name(&entry), readout.name, q[0], q[1]
                            ));
                        }
                        entry["interval"] = json!(q);
                    }
                    entry
                })
                .collect()
        };
        let parameter = |i: usize| json!({"parameter": names[i]});
        let first = entries(Family::First, &parameter);
        let total = entries(Family::Total, &parameter);
        let second = gsa.second_order.then(|| {
            entries(
                Family::Second,
                &|p| json!({"parameters": [names[pairs[p].0], names[pairs[p].1]]}),
            )
        });
        record["mean"] = json!(point.mean);
        record["variance"] = json!(point.variance);
        if !(point.variance.is_finite() && point.variance > 0.0) {
            // serde_json writes a non-finite variance as null.
            record["variance"] = Value::Null;
            warnings.push(format!(
                "variance of readout {} underflows or overflows in its output units and is reported as null; its indices were computed on a rescaled readout",
                readout.name
            ));
        }
        record["first_order"] = json!(first);
        record["total_order"] = json!(total);
        if let Some(second) = second {
            record["second_order"] = json!(second);
        }
        record["sum_first_order"] = json!(point.first.iter().sum::<f64>());
        let y: Vec<f64> = fa.iter().chain(&fb).copied().collect();
        record["prcc"] = match prcc(&x, &y) {
            Some(values) => json!(values
                .iter()
                .enumerate()
                .map(|(i, value)| json!({
                    "parameter": names[i],
                    "estimate": value.map(|v| v.0),
                    // Dropping failed base samples selects the surviving A
                    // and B points jointly, so they are no longer the
                    // independent sample the Fisher z p-value assumes.
                    "p_value": if failures.is_empty() { value.map(|v| v.1) } else { None },
                }))
                .collect::<Vec<_>>()),
            None => Value::Null,
        };
        records.push(record);
    }
    let mut identity = request_identity;
    identity["native"] = Value::Null;
    identity["build"] = build_identity();
    let result = json!({
        "schema": "qspquest.global-sensitivity/v0.1",
        "method": {
            "sampling": "independent_monte_carlo_ab_matrices",
            "first_order": "saltelli_2010",
            "total_order": "jansen_1999",
            "second_order": if gsa.second_order { json!("saltelli_2002") } else { Value::Null },
            "intervals": if gsa.bootstrap > 0 { json!("percentile_bootstrap_over_base_samples") } else { Value::Null },
            "prcc": "rank_correlation_precision_matrix_fisher_z",
        },
        "seed": gsa.seed,
        "random_stream": RANDOM_STREAM,
        "base_samples": n,
        "successful_samples": m,
        "failed_samples": failures.len(),
        "design": if failures.is_empty() { "complete" } else { "filtered" },
        "failures": failures.iter().take(20).collect::<Vec<_>>(),
        "bootstrap": gsa.bootstrap,
        "confidence": gsa.confidence,
        "simulations": budget.used(),
        "parameters": gsa.distributions.iter().map(Distribution::describe).collect::<Vec<_>>(),
        "readouts": records,
        "warnings": warnings,
        "interpretation": "First-order indices are the share of readout variance explained by one parameter alone; total-order indices add all its interactions. Indices are relative to the stated parameter distributions and are Monte Carlo estimates: small negative values are sampling noise around zero.",
        "identity": identity,
    });
    // Polled after the result is assembled: a cancellation that arrived
    // during post-processing is not a success.
    after_simulating(&budget, control, || checkpoint_state(&completed))?;
    Ok(result)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    First,
    Total,
    Second,
}

impl Family {
    fn of(self, indices: &Indices) -> &[f64] {
        match self {
            Self::First => &indices.first,
            Self::Total => &indices.total,
            Self::Second => &indices.second,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::First => "first-order",
            Self::Total => "total-order",
            Self::Second => "second-order",
        }
    }
}

fn entry_name(entry: &Value) -> String {
    entry["parameter"].as_str().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_allowance_includes_the_stated_fraction() {
        assert_eq!(allowed_failures(0.29, 100), 29);
        assert_eq!(allowed_failures(0.0, 100), 0);
        assert_eq!(allowed_failures(0.5, 33), 16);
    }
    use std::f64::consts::PI;

    /// Ishigami function with a = 7, b = 0.1 on [-pi, pi]^3. Closed-form
    /// indices: Sobol & Levitan (1999); Saltelli et al. (2008), section 4.
    fn ishigami(x: &[f64]) -> f64 {
        x[0].sin() + 7.0 * x[1].sin().powi(2) + 0.1 * x[2].powi(4) * x[0].sin()
    }

    fn closed_form() -> ([f64; 3], [f64; 3], f64) {
        let (a, b) = (7.0_f64, 0.1_f64);
        let v1 = 0.5 * (1.0 + b * PI.powi(4) / 5.0).powi(2);
        let v2 = a * a / 8.0;
        let v13 = b * b * PI.powi(8) * (1.0 / 18.0 - 1.0 / 50.0);
        let v = v1 + v2 + v13;
        (
            [v1 / v, v2 / v, 0.0],
            [(v1 + v13) / v, v2 / v, v13 / v],
            v13 / v,
        )
    }

    #[test]
    fn estimators_recover_the_ishigami_indices() {
        let n = 40_000;
        let mut stream = super::super::rng::Stream::new(20_260_101);
        let mut draw =
            || -> Vec<f64> { (0..3).map(|_| -PI + 2.0 * PI * stream.uniform()).collect() };
        let (mut fa, mut fb) = (Vec::new(), Vec::new());
        let (mut fab, mut fba) = (vec![Vec::new(); 3], vec![Vec::new(); 3]);
        for _ in 0..n {
            let (a, b) = (draw(), draw());
            fa.push(ishigami(&a));
            fb.push(ishigami(&b));
            for i in 0..3 {
                let mut ab = a.clone();
                ab[i] = b[i];
                fab[i].push(ishigami(&ab));
                let mut ba = b.clone();
                ba[i] = a[i];
                fba[i].push(ishigami(&ba));
            }
        }
        let all: Vec<usize> = (0..n).collect();
        let indices = estimate(&fa, &fb, &fab, &fba, &all).unwrap();
        let (first, total, s13) = closed_form();
        for i in 0..3 {
            assert!(
                (indices.first[i] - first[i]).abs() < 0.03,
                "S{i}: {:?} vs {first:?}",
                indices.first
            );
            assert!(
                (indices.total[i] - total[i]).abs() < 0.03,
                "ST{i}: {:?} vs {total:?}",
                indices.total
            );
        }
        // Pairs (0,1), (0,2), (1,2): only x1-x3 interact.
        assert!(indices.second[0].abs() < 0.05, "{:?}", indices.second);
        assert!(
            (indices.second[1] - s13).abs() < 0.05,
            "{:?} vs {s13}",
            indices.second
        );
        assert!(indices.second[2].abs() < 0.05, "{:?}", indices.second);
        // A constant readout has no indices.
        // 0.1 is not exact in binary, so the summed mean rounds away from it.
        let constant = vec![0.1; n];
        assert!(estimate(
            &constant,
            &constant,
            std::slice::from_ref(&constant),
            &[],
            &all
        )
        .is_none());
        // Indices do not depend on the readout's units: scaled to 1e-200
        // (whose squares underflow) or 1e155 (whose squares overflow) they
        // match the unscaled ones to rounding.
        for factor in [1e-200, 1e155] {
            let scaled = |v: &[f64]| v.iter().map(|x| x * factor).collect::<Vec<f64>>();
            let tiny = estimate(
                &scaled(&fa),
                &scaled(&fb),
                &fab.iter().map(|c| scaled(c)).collect::<Vec<_>>(),
                &fba.iter().map(|c| scaled(c)).collect::<Vec<_>>(),
                &all,
            )
            .expect("defined at any scale");
            for (x, y) in tiny.total.iter().zip(&indices.total) {
                assert!((x - y).abs() < 1e-12, "{factor}: {x} vs {y}");
            }
            for (x, y) in tiny.second.iter().zip(&indices.second) {
                assert!((x - y).abs() < 1e-12, "{factor}: {x} vs {y}");
            }
        }
        // So is one whose A and B values are constant while a hybrid varies:
        // the variance comes from A and B alone.
        let mut hybrid = constant.clone();
        hybrid[0] = 1.0;
        assert!(estimate(&constant, &constant, &[hybrid], &[], &all).is_none());
    }

    #[test]
    fn readouts_near_the_floating_point_limit_keep_their_indices() {
        // y = 1.7e308 * x1 with x uniform on [-1, 1]: differences between
        // readouts overflow, but the indices must equal those of y = x1 on
        // the same draws.
        let mut stream = super::super::rng::Stream::new(7);
        let n = 2000;
        let mut a: Vec<[f64; 2]> = (0..n)
            .map(|_| [2.0 * stream.uniform() - 1.0, 2.0 * stream.uniform() - 1.0])
            .collect();
        a[0][0] = 0.9;
        let b: Vec<[f64; 2]> = (0..n)
            .map(|_| [2.0 * stream.uniform() - 1.0, 2.0 * stream.uniform() - 1.0])
            .collect();
        let all: Vec<usize> = (0..n).collect();
        let at = |c: f64| {
            let fa: Vec<f64> = a.iter().map(|x| c * x[0]).collect();
            let fb: Vec<f64> = b.iter().map(|x| c * x[0]).collect();
            // AB_i takes column i from B.
            let fab = vec![fb.clone(), fa.clone()];
            estimate(&fa, &fb, &fab, &[], &all).expect("indices are defined")
        };
        let (huge, unit) = (at(1.7e308), at(1.0));
        for (x, y) in huge
            .first
            .iter()
            .chain(&huge.total)
            .zip(unit.first.iter().chain(&unit.total))
        {
            assert!((x - y).abs() < 1e-12, "{x} vs {y}");
        }
        assert!(
            unit.total[0] > 0.9 && unit.total[1] == 0.0,
            "{:?}",
            unit.total
        );
        // Its variance, about 1e616, is not representable in output units.
        assert!(huge.variance.is_infinite());
    }

    #[test]
    fn prcc_matches_a_linear_rank_model_and_ignores_noise_columns() {
        let mut stream = super::super::rng::Stream::new(5);
        let x: Vec<Vec<f64>> = (0..2000)
            .map(|_| vec![stream.uniform(), stream.uniform(), stream.uniform()])
            .collect();
        // Monotone in x0, decreasing in x1, independent of x2.
        let y: Vec<f64> = x.iter().map(|r| (3.0 * r[0]).exp() - 2.0 * r[1]).collect();
        let values: Vec<(f64, f64)> = prcc(&x, &y).unwrap().into_iter().flatten().collect();
        assert!(values[0].0 > 0.9 && values[0].1 < 1e-10, "{values:?}");
        assert!(values[1].0 < -0.5 && values[1].1 < 1e-10, "{values:?}");
        assert!(values[2].0.abs() < 0.1 && values[2].1 > 1e-3, "{values:?}");
        assert!(prcc(&x, &vec![2.0; 2000]).is_none());
        // A strictly decreasing readout of one column has PRCC -1 with that
        // column alone or controlling for others; when another column
        // determines the readout, that column's coefficient is undefined.
        let single: Vec<Vec<f64>> = x.iter().map(|r| vec![r[0]]).collect();
        let decreasing: Vec<f64> = x.iter().map(|r| (-r[0]).exp()).collect();
        assert_eq!(prcc(&single, &decreasing).unwrap()[0].unwrap().0, -1.0);
        let joint = prcc(&x, &decreasing).unwrap();
        assert!((joint[0].unwrap().0 + 1.0).abs() < 1e-9, "{joint:?}");
        assert!(joint[1].is_none() && joint[2].is_none(), "{joint:?}");
    }

    #[test]
    fn ranks_average_ties() {
        assert_eq!(ranks(&[3.0, 1.0, 3.0, 2.0]), vec![3.5, 1.0, 3.5, 2.0]);
    }
}
