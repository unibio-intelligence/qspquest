//! Virtual population generation by plausibility screening.
//!
//! Candidate patients are drawn independently from bounded parameter
//! distributions, each from its own random substream, and simulated. A
//! candidate whose readouts lie within every constraint is a plausible
//! virtual patient. Candidates are evaluated in fixed batches; generation
//! stops after the batch in which the requested count is reached, and the
//! first `count` plausible patients in candidate order are kept. The
//! population and the simulation count therefore do not depend on the
//! worker count.
use super::common::*;
use super::control::{after_simulating, boundary, Control};
use super::distributions::{self, Distribution};
use super::planning::OperationPlan;
use super::readouts::{self, Readout};
use super::rng::{substream, RANDOM_STREAM};
use crate::document::CompiledDocument;
use serde_json::{json, Map, Value};
use std::sync::Arc;

pub const OPERATION: &str = "virtual_population";

pub const VP_ARGUMENTS: [&str; 10] = [
    "run",
    "parameters",
    "readouts",
    "constraints",
    "count",
    "max_candidates",
    "calibration",
    "seed",
    "workers",
    "max_simulations",
];

pub const DEFAULT_MAX_SIMULATIONS: u64 = 100_000;
/// Candidates evaluated between stopping checks.
const BATCH: usize = 32;

/// Accepted range of one readout.
pub(super) struct Constraint {
    pub readout: usize,
    pub lower: Option<f64>,
    pub upper: Option<f64>,
}

impl Constraint {
    fn holds(&self, values: &[f64]) -> bool {
        let v = values[self.readout];
        self.lower.is_none_or(|l| v >= l) && self.upper.is_none_or(|u| v <= u)
    }
}

pub(super) struct Vp {
    distributions: Vec<Distribution>,
    pub(super) readouts: Vec<Readout>,
    constraints: Vec<Constraint>,
    calibration: Option<Value>,
    run: Value,
    count: usize,
    max_candidates: usize,
    seed: u64,
    workers: usize,
    max_simulations: u64,
    prepared: Value,
}

fn constraints(value: Option<&Value>, readouts: &[Readout]) -> Result<Vec<Constraint>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return fail("constraints must be an array of {readout, lower, upper} records");
    };
    let mut result: Vec<Constraint> = Vec::new();
    for item in items {
        let Some(object) = item.as_object() else {
            return fail("constraints must be an array of {readout, lower, upper} records");
        };
        if let Some(key) = object
            .keys()
            .find(|k| !["readout", "lower", "upper"].contains(&k.as_str()))
        {
            return fail(format!("unknown constraint field {key}"));
        }
        let name = object.get("readout").and_then(Value::as_str).unwrap_or("");
        let readout = readouts::position(readouts, name)?;
        if result.iter().any(|c| c.readout == readout) {
            return fail(format!("readout {name} has more than one constraint"));
        }
        let bound = |key: &str| match object.get(key).filter(|v| !v.is_null()) {
            None => Ok(None),
            v => finite(v, &format!("constraint {name}.{key}")).map(Some),
        };
        let (lower, upper) = (bound("lower")?, bound("upper")?);
        match (lower, upper) {
            (None, None) => {
                return fail(format!("constraint on {name} needs a lower or upper bound"))
            }
            (Some(l), Some(u)) if !(l < u) => {
                return fail(format!("constraint on {name} needs lower < upper"))
            }
            _ => {}
        }
        result.push(Constraint {
            readout,
            lower,
            upper,
        });
    }
    Ok(result)
}

pub(super) fn admit(model: &Arc<CompiledDocument>, arguments: &Value) -> Result<Vp> {
    let args = Arguments::new(arguments, &VP_ARGUMENTS)?;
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
    let constraints = constraints(args.get("constraints"), &readouts)?;
    let count = args.int("count", 100, 1, 10_000)? as usize;
    let max_simulations = args.int("max_simulations", DEFAULT_MAX_SIMULATIONS, 1, 1_000_000)?;
    let max_candidates = args.int(
        "max_candidates",
        (20 * count as u64).min(max_simulations),
        1,
        1_000_000,
    )? as usize;
    if max_candidates < count {
        return fail("max_candidates must be at least count");
    }
    if max_candidates as u64 > max_simulations {
        return fail_code(
            format!("{OPERATION} may evaluate max_candidates = {max_candidates} candidates, more than max_simulations {max_simulations}"),
            "budget",
        );
    }
    let calibration = args.get("calibration").cloned();
    if let Some(value) = &calibration {
        super::vp_calibration::parse(value, &readouts)?;
    }
    Ok(Vp {
        distributions,
        readouts,
        constraints,
        calibration,
        run,
        count,
        max_candidates,
        seed: args.int("seed", 1009, 0, MAX_SEED)?,
        workers: args.int("workers", 1, 1, 8)? as usize,
        max_simulations,
        prepared,
    })
}

pub(super) fn plan(model: &Arc<CompiledDocument>, arguments: &Value) -> Result<OperationPlan> {
    let vp = admit(model, arguments)?;
    Ok(OperationPlan {
        stochastic: true,
        max_simulations: vp.max_simulations,
        // Generation stops once the count is reached; only the bound is fixed.
        required: None,
        controls: json!({
            "seed": vp.seed,
            "workers": vp.workers,
            "count": vp.count,
            "max_candidates": vp.max_candidates,
            "batch": BATCH,
        }),
        parameters: vp
            .distributions
            .iter()
            .map(Distribution::describe)
            .collect(),
        readouts: vp.readouts.iter().map(Readout::describe).collect(),
        runs: vec![vp.prepared],
    })
}

/// One evaluated candidate: index, parameter values, stream id and its
/// readouts or recoverable failure.
type Evaluated = (
    usize,
    Vec<f64>,
    String,
    std::result::Result<Vec<f64>, AnalysisError>,
);

/// A plausible patient: candidate index, stream, parameter values, readouts.
pub(super) struct Patient {
    pub index: usize,
    pub stream_id: String,
    pub values: Vec<f64>,
    pub readouts: Vec<f64>,
}

#[derive(Default)]
struct Progress {
    evaluated: usize,
    patients: Vec<Patient>,
    /// Candidates that simulated but failed each named constraint.
    rejected: Map<String, Value>,
    /// Candidates whose simulation failed, kept apart from constraint
    /// rejections so a readout name cannot merge the two.
    simulation_failures: usize,
    /// Plausible candidates in the last batch beyond `count`.
    surplus: usize,
    /// Simulations charged by committed batches. A batch interrupted by
    /// cancellation reruns from its first candidate on resume, so its partial
    /// work is not charged to the checkpoint.
    simulations: usize,
    failures: Vec<Value>,
}

impl Progress {
    fn count_rejection(&mut self, reason: &str) {
        let slot = self.rejected.entry(reason.to_string()).or_insert(json!(0));
        *slot = json!(slot.as_u64().unwrap_or(0) + 1);
    }
    fn state(&self) -> Value {
        json!({
            "evaluated": self.evaluated,
            "patients": self.patients.iter().map(|p| json!({"index": p.index, "stream_id": p.stream_id, "readouts": p.readouts})).collect::<Vec<_>>(),
            "rejected": self.rejected,
            "simulation_failures": self.simulation_failures,
            "surplus_plausible": self.surplus,
            "failures": self.failures,
            "simulations": self.simulations,
        })
    }
}

/// Generate a virtual population; see the module documentation.
pub fn virtual_population(
    model: &Arc<CompiledDocument>,
    arguments: &Value,
    control: &mut dyn Control,
) -> Result<Value> {
    let vp = admit(model, arguments)?;
    let specs: Vec<Spec> = vp.distributions.iter().map(|d| d.spec.clone()).collect();
    let budget = Budget::new(vp.max_simulations, control.cancel_flag())?;
    let mut inputs = arguments.clone();
    inputs.as_object_mut().expect("object").remove("workers");
    inputs["seed"] = json!(vp.seed.to_string());
    let request_identity = identity(model, &inputs)?;
    let context = json!({"request": request_identity, "build": build_identity(), "random_stream": RANDOM_STREAM});
    let candidate = |index: usize| -> (Vec<f64>, String) {
        let mut unit = substream(vp.seed, OPERATION, index as u64);
        let values = vp
            .distributions
            .iter()
            .map(|d| d.quantile(unit.stream.uniform()))
            .collect();
        (values, unit.id)
    };
    let mut progress = Progress::default();
    if let Some(saved) = control.start(OPERATION, &context)? {
        let invalid = || {
            AnalysisError::new(
                "checkpoint",
                "virtual population checkpoint state is invalid",
            )
        };
        let evaluated = saved
            .get("evaluated")
            .and_then(Value::as_u64)
            .ok_or_else(invalid)? as usize;
        let patients = saved
            .get("patients")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        if evaluated > vp.max_candidates
            || !evaluated.is_multiple_of(BATCH) && evaluated != vp.max_candidates
        {
            return Err(invalid());
        }
        for item in patients {
            let index = item
                .get("index")
                .and_then(Value::as_u64)
                .ok_or_else(invalid)? as usize;
            let (values, stream_id) = candidate(index);
            let readouts = numbers(item.get("readouts").unwrap_or(&Value::Null), "readouts")
                .map_err(|_| invalid())?;
            if index >= evaluated
                || item.get("stream_id").and_then(Value::as_str) != Some(stream_id.as_str())
                || readouts.len() != vp.readouts.len()
            {
                return Err(invalid());
            }
            progress.patients.push(Patient {
                index,
                stream_id,
                values,
                readouts,
            });
        }
        progress.evaluated = evaluated;
        progress.surplus = saved
            .get("surplus_plausible")
            .and_then(Value::as_u64)
            .ok_or_else(invalid)? as usize;
        progress.rejected = saved
            .get("rejected")
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(invalid)?;
        progress.simulation_failures = saved
            .get("simulation_failures")
            .and_then(Value::as_u64)
            .filter(|&failed| failed as usize <= evaluated)
            .ok_or_else(invalid)? as usize;
        progress.failures = saved
            .get("failures")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(invalid)?;
        progress.simulations = saved
            .get("simulations")
            .and_then(Value::as_u64)
            .filter(|&used| used as usize <= evaluated)
            .ok_or_else(invalid)? as usize;
        budget.restore(saved.get("simulations"))?;
    }
    let evaluate = |index: usize| -> Result<Evaluated> {
        let (values, stream_id) = candidate(index);
        let attempt = (|| {
            let bound: Vec<(&Spec, f64)> = specs.iter().zip(values.iter().copied()).collect();
            let result = budget.run(model, &bind(&vp.run, &bound)?)?;
            readouts::evaluate(&vp.readouts, &result)
        })();
        match attempt {
            Err(error) if !sampled_trial_failure(&error) => Err(error),
            outcome => Ok((index, values, stream_id, outcome)),
        }
    };
    while progress.patients.len() < vp.count && progress.evaluated < vp.max_candidates {
        let end = (progress.evaluated + BATCH).min(vp.max_candidates);
        let mut batch = Vec::with_capacity(end - progress.evaluated);
        let outcome = super::work::ordered(
            (progress.evaluated..end).collect(),
            vp.workers,
            &evaluate,
            &mut |item| {
                batch.push(item);
                Ok(())
            },
        );
        if let Err(error) = outcome {
            if error.code == "cancelled" || error.code == "budget" {
                control.retain(progress.state())?;
            }
            return Err(error);
        }
        for (index, values, stream_id, outcome) in batch {
            match outcome {
                Err(error) => {
                    progress.simulation_failures += 1;
                    if progress.failures.len() < 20 {
                        progress.failures.push(json!({
                            "candidate": index,
                            "code": error.code,
                            "message": error.message,
                            "parameters": scalar_parameters(&specs, &values),
                        }));
                    }
                }
                Ok(readouts) => {
                    // Count every failed constraint, so a count does not
                    // depend on the order the constraints are listed in.
                    let mut plausible = true;
                    for c in vp.constraints.iter().filter(|c| !c.holds(&readouts)) {
                        progress.count_rejection(&vp.readouts[c.readout].name);
                        plausible = false;
                    }
                    if plausible && progress.patients.len() < vp.count {
                        progress.patients.push(Patient {
                            index,
                            stream_id,
                            values,
                            readouts,
                        });
                    } else if plausible {
                        progress.surplus += 1;
                    }
                }
            }
        }
        progress.evaluated = end;
        // Batches run one after another, so everything charged so far
        // belongs to committed batches.
        progress.simulations = budget.used();
        // Units are committed batches, so checkpoint cadence follows
        // evaluated work even while the plausible count stalls.
        let reported = boundary(
            control,
            OPERATION,
            end.div_ceil(BATCH),
            vp.max_candidates.div_ceil(BATCH),
            budget.used(),
            budget.maximum,
            progress.patients.len() >= vp.count || end == vp.max_candidates,
            || progress.state(),
        );
        if let Err(error) = reported {
            if error.code == "cancelled" {
                control.retain(progress.state())?;
            }
            return Err(error);
        }
    }
    let mut warnings: Vec<String> = Vec::new();
    let complete = progress.patients.len() >= vp.count;
    if !complete {
        warnings.push(format!(
            "found {} of {} plausible patients in {} candidates; widen the parameter distributions, relax the constraints or raise max_candidates",
            progress.patients.len(),
            vp.count,
            progress.evaluated
        ));
    }
    // Calibration runs after the last simulation boundary; keep the
    // evaluated batches if cancelled here.
    after_simulating(&budget, control, || progress.state())?;
    let calibration = match &vp.calibration {
        None => None,
        Some(value) => {
            let calibrated = super::vp_calibration::calibrate(
                value,
                &vp.readouts,
                &progress.patients,
                vp.seed,
                &mut warnings,
                &|| budget.check(),
            );
            match calibrated {
                Ok(c) => Some(c),
                Err(error) => {
                    if error.code == "cancelled" {
                        control.retain(progress.state())?;
                    }
                    return Err(error);
                }
            }
        }
    };
    // Weights that did not attain the targets are the last iterate of an
    // unbounded dual, not a closest match: they stay in the record for
    // inspection, but the draws are the uncalibrated population.
    let mut calibration = calibration;
    if let Some(c) = calibration.as_mut() {
        let source = if c.record["status"] == "attained" {
            "calibrated"
        } else {
            "uncalibrated"
        };
        c.record["parameter_draws"] = json!(source);
    }
    let attained = calibration
        .as_ref()
        .filter(|c| c.record["status"] == "attained");
    if calibration.is_some() && attained.is_none() {
        warnings.push(
            "parameter_draws are the uncalibrated plausible population because calibration did not attain its targets".to_string(),
        );
    }
    // Unweighted selection: every patient once, or the calibration's resample.
    let selected: Vec<usize> = match attained {
        Some(c) => c.selected.clone(),
        None => (0..progress.patients.len()).collect(),
    };
    // Above the draw limit, resample the calibrated weights directly at the
    // limit: thinning the ordered resample would distort the weights.
    let draw_rows: Vec<usize> = match attained {
        Some(c) if selected.len() > super::exposure::MAX_PARAMETER_DRAWS => {
            super::vp_calibration::resample(
                &c.weights,
                super::exposure::MAX_PARAMETER_DRAWS,
                vp.seed,
            )
        }
        _ => selected.clone(),
    };
    let selected_values: Vec<&[f64]> = draw_rows
        .iter()
        .map(|&i| progress.patients[i].values.as_slice())
        .collect();
    let parameter_draws =
        super::exposure::regimen_parameter_draws(&specs, &selected_values, &mut warnings);
    // selected_unique describes the internal resample; this counts the
    // distinct mappings actually exported, after filtering and thinning.
    if let Some(c) = calibration.as_mut() {
        let distinct: std::collections::BTreeSet<String> =
            parameter_draws.iter().map(Value::to_string).collect();
        c.record["parameter_draws_unique"] = json!(distinct.len());
    }
    let patients: Vec<Value> = progress
        .patients
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut record = json!({
                "id": format!("vp_{}", p.index),
                "candidate": p.index,
                "stream_id": p.stream_id,
                "parameters": scalar_parameters(&specs, &p.values),
                "readouts": vp.readouts.iter().zip(&p.readouts).map(|(r, v)| (r.name.clone(), json!(v))).collect::<Map<_, _>>(),
            });
            if let Some(c) = &calibration {
                record["weight"] = json!(c.weights[i]);
            }
            record
        })
        .collect();
    if progress.simulation_failures > 0 {
        warnings.push(format!(
            "{} candidates failed to simulate and were excluded; if failures depend on the parameters, the population is also conditioned on simulating successfully, and acceptance_rate counts both",
            progress.simulation_failures
        ));
    }
    let mut identity = request_identity;
    identity["native"] = Value::Null;
    identity["build"] = build_identity();
    let result = json!({
        "schema": "qspquest.virtual-population/v0.1",
        "status": if complete { "complete" } else { "candidate_limit" },
        "seed": vp.seed,
        "random_stream": RANDOM_STREAM,
        "count_requested": vp.count,
        "plausible_count": progress.patients.len(),
        "candidates_evaluated": progress.evaluated,
        "surplus_plausible": progress.surplus,
        "acceptance_rate": (progress.patients.len() + progress.surplus) as f64 / progress.evaluated.max(1) as f64,
        "rejected": progress.rejected,
        "simulation_failures": progress.simulation_failures,
        "failures": progress.failures,
        "parameters": vp.distributions.iter().map(Distribution::describe).collect::<Vec<_>>(),
        "readouts": vp.readouts.iter().map(Readout::describe).collect::<Vec<_>>(),
        "constraints": vp.constraints.iter().map(|c| json!({"readout": vp.readouts[c.readout].name, "lower": c.lower, "upper": c.upper})).collect::<Vec<_>>(),
        "summary": summary(&vp.readouts, &progress.patients, &(0..progress.patients.len()).collect::<Vec<_>>()),
        "virtual_patients": patients,
        "calibration": calibration.map(|c| c.record),
        "parameter_draws": parameter_draws,
        "simulations": budget.used(),
        "warnings": warnings,
        "interpretation": if progress.simulation_failures == 0 {
            "Plausible patients are draws from the parameter distributions restricted to the constraints; acceptance_rate estimates how much of that distribution is plausible. Without calibration the population is not fitted to any clinical distribution."
        } else {
            "Plausible patients are draws from the parameter distributions restricted to the constraints and to simulating successfully; some candidates failed to simulate, so acceptance_rate estimates the fraction that both simulate and satisfy the constraints, not the plausible fraction of the whole distribution. Without calibration the population is not fitted to any clinical distribution."
        },
        "identity": identity,
    });
    // Polled after the result is assembled (summaries sort every readout):
    // a cancellation that arrived during post-processing is not a success.
    after_simulating(&budget, control, || progress.state())?;
    Ok(result)
}

/// Mean, SD and 5/50/95th percentiles of each readout over `rows`.
pub(super) fn summary(readouts: &[Readout], patients: &[Patient], rows: &[usize]) -> Value {
    let mut map = Map::new();
    for (r, readout) in readouts.iter().enumerate() {
        let values: Vec<f64> = rows.iter().map(|&i| patients[i].readouts[r]).collect();
        if values.is_empty() {
            map.insert(readout.name.clone(), Value::Null);
            continue;
        }
        let q = super::stats::quantiles(&values, &[0.05, 0.5, 0.95]);
        let (mean, sd) = super::stats::mean_sd(&values, None);
        map.insert(
            readout.name.clone(),
            json!({
                "mean": mean,
                // serde_json writes the NaN SD of a single patient as null.
                "sd": sd,
                "p05": q[0], "median": q[1], "p95": q[2],
            }),
        );
    }
    Value::Object(map)
}
