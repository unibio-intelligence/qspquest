//! Checked numerical derivatives of initial values, model parameters and native regimens.
use super::common::*;
use crate::document::{CompiledDocument, EventMark};
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Arguments accepted by `event_sensitivities`.
pub const SENSITIVITY_ARGUMENTS: [&str; 6] = [
    "run",
    "parameters",
    "relative_step",
    "relative_tolerance",
    "absolute_tolerance",
    "max_simulations",
];

struct StepEstimate {
    central: Vec<Vec<f64>>,
    side_gap: Vec<Vec<f64>>,
}

/// Differentiate initial values, administration quantities and model parameters.
/// The two central estimates must agree. Extrapolated one-sided gaps
/// also detect a cusp that symmetric differences alone can hide.
/// Moving boundaries must preserve event order and remain between observations.
pub fn event_sensitivities(model: &Arc<CompiledDocument>, arguments: &Value) -> Result<Value> {
    let args = Arguments::new(arguments, &SENSITIVITY_ARGUMENTS)?;
    let run = args.required("run")?;
    let specs = parameter_specs(args.required("parameters")?)?;
    let relative_step = args.float("relative_step", 1e-3)?;
    let relative_tolerance = args.float("relative_tolerance", 0.02)?;
    let absolute_tolerance = args.float("absolute_tolerance", 1e-6)?;
    if !(0.0 < relative_step && relative_step < 0.1)
        || !(0.0 < relative_tolerance && relative_tolerance < 1.0)
        || absolute_tolerance <= 0.0
    {
        return fail("derivative steps and tolerances must be finite positive values");
    }
    let budget = Budget::new(args.int("max_simulations", 1000, 1, 1_000_000)?, None)?;
    let values: Vec<f64> = specs.iter().map(|s| s.initial).collect();
    let bound = |values: &[f64]| -> Result<Value> {
        bind(
            run,
            &specs.iter().zip(values.iter().copied()).collect::<Vec<_>>(),
        )
    };
    let (baseline, baseline_marks) = budget.run_traced(model, &bound(&values)?)?;
    let mut derivatives = Map::new();
    let mut errors = Map::new();
    for (index, spec) in specs.iter().enumerate() {
        let center = spec.initial;
        let h = relative_step * center.abs().max((spec.upper - spec.lower) * 0.1);
        if center - h <= spec.lower || center + h >= spec.upper {
            return fail(
                "central derivatives require an interior parameter with room for both steps",
            );
        }
        let mut approximations = Vec::new();
        for step in [h, h / 2.0] {
            let mut perturbed = Vec::new();
            let mut event_marks = Vec::new();
            for sign in [-1.0, 1.0] {
                let mut trial = values.clone();
                trial[index] += sign * step;
                let (result, marks) = budget.run_traced(model, &bound(&trial)?)?;
                if result.times != baseline.times || result.sides != baseline.sides {
                    return fail_code(
                        "moving event changes the observation grid; use fixed observation times away from events",
                        "unsupported",
                    );
                }
                if result.outputs.len() != baseline.outputs.len()
                    || result
                        .outputs
                        .iter()
                        .zip(&baseline.outputs)
                        .any(|(a, b)| a.0 != b.0 || a.1 != b.1)
                {
                    return fail("perturbed trajectory changes output names or units");
                }
                event_marks.push(marks);
                perturbed.push(result);
            }
            check_event_motion(
                &baseline_marks,
                &event_marks[0],
                &event_marks[1],
                &baseline.times,
            )?;
            let mut estimate = StepEstimate {
                central: Vec::new(),
                side_gap: Vec::new(),
            };
            for ((up, down), unchanged) in perturbed[1]
                .outputs
                .iter()
                .zip(&perturbed[0].outputs)
                .zip(&baseline.outputs)
            {
                let (central, gap) =
                    up.2.iter()
                        .zip(&down.2)
                        .zip(&unchanged.2)
                        .map(|((hi, lo), current)| {
                            let right = (hi - current) / step;
                            let left = (current - lo) / step;
                            ((right + left) / 2.0, right - left)
                        })
                        .unzip();
                estimate.central.push(central);
                estimate.side_gap.push(gap);
            }
            approximations.push(estimate);
        }
        let mut by_output = Map::new();
        let mut error_by_output = Map::new();
        for (k, (name, unit, _)) in baseline.outputs.iter().enumerate() {
            let coarse = &approximations[0].central[k];
            let fine = &approximations[1].central[k];
            let difference: Vec<f64> = fine
                .iter()
                .zip(coarse)
                .map(|(a, b)| (a - b).abs())
                .collect();
            let one_sided = approximations[1].side_gap[k]
                .iter()
                .zip(&approximations[0].side_gap[k])
                .map(|(fine, coarse)| 2.0 * fine - coarse);
            if difference
                .iter()
                .zip(fine)
                .zip(one_sided)
                .any(|((difference, value), gap)| {
                    let tolerance = absolute_tolerance + relative_tolerance * value.abs();
                    !value.is_finite()
                        || !gap.is_finite()
                        || *difference > tolerance
                        || gap.abs() > 4.0 * tolerance
                })
            {
                return fail_code(
                    format!(
                        "derivative for {}/{name} is discontinuous or unresolved at the requested grid",
                        spec.name
                    ),
                    "unsupported",
                );
            }
            by_output.insert(
                name.clone(),
                json!({"values": fine, "unit": format!("({unit})/({})", spec.unit)}),
            );
            error_by_output.insert(name.clone(), json!(difference));
        }
        derivatives.insert(spec.name.clone(), Value::Object(by_output));
        errors.insert(spec.name.clone(), Value::Object(error_by_output));
    }
    let mut identity = identity(model, arguments)?;
    identity["native"] = baseline.identity.clone();
    Ok(json!({
        "schema": "qspquest.event-sensitivities/v0.2",
        "method": "checked_central_difference",
        "times": baseline.times,
        "sides": baseline.sides,
        "time_unit": baseline.time_unit,
        "derivatives": derivatives,
        "step_difference": errors,
        "simulations": budget.used(),
        "identity": identity,
    }))
}

fn check_event_motion(
    baseline: &[EventMark],
    minus: &[EventMark],
    plus: &[EventMark],
    observations: &[f64],
) -> Result<()> {
    let error = || {
        AnalysisError::new("unsupported",
        "a perturbed event crosses an observation or changes event order; choose fixed observations away from moving events")
    };
    if baseline.len() != minus.len() || baseline.len() != plus.len() {
        return Err(error());
    }
    let key = |event: &EventMark| (event.kind, event.target, event.source, event.occurrence);
    for (base, (lo, hi)) in baseline.iter().zip(minus.iter().zip(plus)) {
        if key(lo) != key(base) || key(hi) != key(base) {
            return Err(error());
        }
        let earliest = lo.time.min(hi.time).min(base.time);
        let latest = lo.time.max(hi.time).max(base.time);
        if earliest != latest && observations.iter().any(|t| earliest <= *t && *t <= latest) {
            return Err(error());
        }
    }
    let coincidence = |events: &[EventMark]| {
        events
            .windows(2)
            .map(|pair| pair[0].time == pair[1].time)
            .collect::<Vec<_>>()
    };
    let original = coincidence(baseline);
    if coincidence(minus) != original || coincidence(plus) != original {
        return Err(error());
    }
    Ok(())
}
