//! Calibration of a plausible virtual population to target readout moments.
//!
//! The weights are those of largest entropy relative to equal weights whose
//! weighted mean and standard deviation of every target readout (on a linear
//! or log scale) equal the target. With standardized values
//! `h = (g - mean) / sd` the conditions are `sum w h = 0` and
//! `sum w (h^2 - 1) = 0`; the weights are `w_i ∝ exp(lambda . phi_i)` with
//! `lambda` minimizing the convex function `log sum exp(lambda . phi_i)`,
//! found by damped Newton steps. A systematic resample of the weights gives
//! an unweighted selection of the same size as the population.
use super::common::*;
use super::linalg;
use super::readouts::{self, Readout};
use super::rng::substream;
use super::virtual_population::Patient;
use serde_json::{json, Value};

pub(super) struct Target {
    readout: usize,
    mean: f64,
    sd: f64,
    log: bool,
}

pub(super) struct Calibrated {
    pub weights: Vec<f64>,
    pub selected: Vec<usize>,
    pub record: Value,
}

/// Parse `{"targets": [{readout, mean, sd, scale?}]}`.
pub(super) fn parse(value: &Value, readouts: &[Readout]) -> Result<Vec<Target>> {
    let object = value
        .as_object()
        .filter(|o| o.keys().all(|k| k == "targets"));
    let Some(items) = object
        .and_then(|o| o.get("targets"))
        .and_then(Value::as_array)
        .filter(|i| (1..=8).contains(&i.len()))
    else {
        return fail("calibration must be {targets: [1..8 {readout, mean, sd, scale}]}");
    };
    let mut targets: Vec<Target> = Vec::new();
    for item in items {
        let Some(entry) = item.as_object() else {
            return fail("each calibration target needs readout, mean and sd");
        };
        if let Some(key) = entry
            .keys()
            .find(|k| !["readout", "mean", "sd", "scale"].contains(&k.as_str()))
        {
            return fail(format!("unknown calibration target field {key}"));
        }
        let name = entry.get("readout").and_then(Value::as_str).unwrap_or("");
        let readout = readouts::position(readouts, name)?;
        if targets.iter().any(|t| t.readout == readout) {
            return fail(format!(
                "readout {name} has more than one calibration target"
            ));
        }
        let log = match entry.get("scale").filter(|v| !v.is_null()) {
            None => false,
            Some(Value::String(s)) if s == "linear" => false,
            Some(Value::String(s)) if s == "log" => true,
            Some(_) => return fail("calibration target scale must be linear or log"),
        };
        let mean = finite(entry.get("mean"), &format!("target {name}.mean"))?;
        let sd = finite(entry.get("sd"), &format!("target {name}.sd"))?;
        if !(sd > 0.0) {
            return fail(format!("target {name}.sd must be positive"));
        }
        targets.push(Target {
            readout,
            mean,
            sd,
            log,
        });
    }
    Ok(targets)
}

/// Weights with `sum w phi = 0` and largest entropy, the largest absolute
/// remaining moment error, and the Newton iterations used. `check` runs
/// before each iteration; its error (cancellation) stops the solve.
pub(super) fn maximum_entropy(
    phi: &[Vec<f64>],
    check: &dyn Fn() -> Result<()>,
) -> Result<(Vec<f64>, f64, usize)> {
    let m = phi[0].len();
    let weights = |lambda: &[f64]| -> (f64, Vec<f64>) {
        let s: Vec<f64> = phi
            .iter()
            .map(|p| p.iter().zip(lambda).map(|(a, b)| a * b).sum())
            .collect();
        let top = s.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let e: Vec<f64> = s.iter().map(|v| (v - top).exp()).collect();
        let total: f64 = e.iter().sum();
        (top + total.ln(), e.into_iter().map(|v| v / total).collect())
    };
    let moments = |w: &[f64]| -> Vec<f64> {
        (0..m)
            .map(|j| w.iter().zip(phi).map(|(a, p)| a * p[j]).sum())
            .collect()
    };
    let mut lambda = vec![0.0; m];
    let (mut objective, mut w) = weights(&lambda);
    let mut iterations = 0;
    while iterations < 200 {
        check()?;
        let g = moments(&w);
        if g.iter().all(|v| v.abs() < 1e-10) {
            break;
        }
        iterations += 1;
        // Weighted covariance of the features is the Hessian.
        let mut hessian = vec![vec![0.0; m]; m];
        for (wi, p) in w.iter().zip(phi) {
            for a in 0..m {
                for b in 0..m {
                    hessian[a][b] += wi * (p[a] - g[a]) * (p[b] - g[b]);
                }
            }
        }
        let scale = (0..m).map(|a| hessian[a][a]).sum::<f64>().max(1e-300);
        let negative: Vec<f64> = g.iter().map(|v| -v).collect();
        let step = [1e-12, 1e-9, 1e-6, 1e-3].iter().find_map(|ridge| {
            let mut h = hessian.clone();
            for (a, row) in h.iter_mut().enumerate() {
                row[a] += ridge * scale;
            }
            linalg::cholesky(&h).map(|l| linalg::cholesky_solve(&l, &negative))
        });
        let Some(step) = step else { break };
        let slope: f64 = g.iter().zip(&step).map(|(a, b)| a * b).sum();
        let mut t = 1.0;
        let mut moved = false;
        for _ in 0..60 {
            let trial: Vec<f64> = lambda.iter().zip(&step).map(|(l, s)| l + t * s).collect();
            let (value, trial_w) = weights(&trial);
            if value.is_finite() && value <= objective + 1e-4 * t * slope {
                (lambda, objective, w) = (trial, value, trial_w);
                moved = true;
                break;
            }
            t *= 0.5;
        }
        if !moved {
            break;
        }
    }
    // NaN-propagating maximum: f64::max would report a NaN residual as zero.
    let error = moments(&w).iter().fold(0.0_f64, |a, v| {
        if a.is_nan() || v.is_nan() {
            f64::NAN
        } else {
            a.max(v.abs())
        }
    });
    Ok((w, error, iterations))
}

/// Systematic resample of `n` indices from normalized weights.
fn systematic(weights: &[f64], n: usize, offset: f64) -> Vec<usize> {
    let mut selected = Vec::with_capacity(n);
    let mut cumulative = 0.0;
    let mut i = 0;
    for k in 0..n {
        let position = (k as f64 + offset) / n as f64;
        while i + 1 < weights.len() && cumulative + weights[i] < position {
            cumulative += weights[i];
            i += 1;
        }
        selected.push(i);
    }
    selected
}

/// Equal weights and every patient once, when calibration cannot run on the
/// plausible population; the population is still returned.
fn not_attempted(n: usize, reason: String, warnings: &mut Vec<String>) -> Calibrated {
    warnings.push(format!("calibration was not attempted: {reason}"));
    Calibrated {
        weights: vec![1.0 / n.max(1) as f64; n],
        selected: (0..n).collect(),
        record: json!({
            "method": "maximum_entropy_moment_matching",
            "status": "not_attempted",
            "reason": reason,
        }),
    }
}

/// `n` patient indices drawn in proportion to `weights` by systematic
/// resampling with the calibration's recorded random offset.
pub(super) fn resample(weights: &[f64], n: usize, seed: u64) -> Vec<usize> {
    let offset = substream(seed, "virtual_population.calibration", 0)
        .stream
        .uniform();
    systematic(weights, n, offset)
}

pub(super) fn calibrate(
    value: &Value,
    readouts: &[Readout],
    patients: &[Patient],
    seed: u64,
    warnings: &mut Vec<String>,
    check: &dyn Fn() -> Result<()>,
) -> Result<Calibrated> {
    let targets = parse(value, readouts)?;
    if patients.len() < 10 {
        return Ok(not_attempted(
            patients.len(),
            format!(
                "calibration needs at least ten plausible patients; found {}",
                patients.len()
            ),
            warnings,
        ));
    }
    let mut phi = Vec::with_capacity(patients.len());
    for patient in patients {
        let mut row = Vec::with_capacity(2 * targets.len());
        let mut squares = Vec::with_capacity(targets.len());
        for t in &targets {
            let v = patient.readouts[t.readout];
            if t.log && !(v > 0.0) {
                return Ok(not_attempted(
                    patients.len(),
                    format!(
                        "calibration target {} is on the log scale but a plausible patient has value {v}; constrain it to positive values",
                        readouts[t.readout].name
                    ),
                    warnings,
                ));
            }
            let h = ((if t.log { v.ln() } else { v }) - t.mean) / t.sd;
            // A tiny target SD can overflow the squared standardized feature.
            if !(h * h).is_finite() {
                return Ok(not_attempted(
                    patients.len(),
                    format!(
                        "calibration target {} gives a non-finite standardized value for a plausible patient; its SD is too small for the population's spread",
                        readouts[t.readout].name
                    ),
                    warnings,
                ));
            }
            row.push(h);
            squares.push(h * h - 1.0);
        }
        row.extend(squares);
        phi.push(row);
    }
    let (weights, error, iterations) = maximum_entropy(&phi, check)?;
    if !error.is_finite() || weights.iter().any(|w| !w.is_finite()) {
        return Ok(not_attempted(
            patients.len(),
            "the calibration weights were not finite".to_string(),
            warnings,
        ));
    }
    let attained = error < 1e-6;
    if !attained {
        warnings.push(format!(
            "calibration could not match the targets (largest standardized moment error {error:.3}); the plausible population may not cover them"
        ));
    }
    let ess = 1.0 / weights.iter().map(|w| w * w).sum::<f64>();
    if ess < 0.1 * patients.len() as f64 {
        warnings.push(format!(
            "calibrated effective sample size {ess:.0} is under 10% of the population; few patients carry the weight"
        ));
    }
    let selected = resample(&weights, patients.len(), seed);
    let mut distinct = selected.clone();
    distinct.dedup();
    let unique = distinct.len();
    let achieved: Vec<Value> = targets
        .iter()
        .map(|t| {
            let g: Vec<f64> = patients
                .iter()
                .map(|p| {
                    let v = p.readouts[t.readout];
                    if t.log {
                        v.ln()
                    } else {
                        v
                    }
                })
                .collect();
            // Rescaled so a representable SD survives when its square
            // would overflow or underflow in output units.
            let (mean, sd) = super::stats::mean_sd(&g, Some(&weights));
            let (unweighted_mean, unweighted_sd) = super::stats::mean_sd(&g, None);
            json!({
                "readout": readouts[t.readout].name,
                "scale": if t.log { "log" } else { "linear" },
                "target_mean": t.mean,
                "target_sd": t.sd,
                "weighted_mean": mean,
                "weighted_sd": sd,
                "unweighted_mean": unweighted_mean,
                "unweighted_sd": unweighted_sd,
            })
        })
        .collect();
    Ok(Calibrated {
        weights,
        record: json!({
            "method": "maximum_entropy_moment_matching",
            "status": if attained { "attained" } else { "not_attained" },
            "iterations": iterations,
            "largest_moment_error": error,
            "effective_sample_size": ess,
            "targets": achieved,
            "selection": "systematic_resampling",
            "selected_unique": unique,
        }),
        selected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_match_attainable_moments_and_report_unattainable_ones() {
        // A uniform grid on [0, 1] reweighted to mean 0.3 and SD 0.15.
        let grid: Vec<f64> = (0..400).map(|i| (i as f64 + 0.5) / 400.0).collect();
        let phi: Vec<Vec<f64>> = grid
            .iter()
            .map(|x| {
                let h = (x - 0.3) / 0.15;
                vec![h, h * h - 1.0]
            })
            .collect();
        let (w, error, _) = maximum_entropy(&phi, &|| Ok(())).unwrap();
        assert!(error < 1e-9, "{error}");
        let mean: f64 = w.iter().zip(&grid).map(|(a, b)| a * b).sum();
        let sd = w
            .iter()
            .zip(&grid)
            .map(|(a, b)| a * (b - mean).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!((mean - 0.3).abs() < 1e-9 && (sd - 0.15).abs() < 1e-9);
        // With mean and variance constraints the maximum-entropy weights are a
        // discretized normal density: log w is quadratic in x.
        let logw: Vec<f64> = w.iter().map(|v| v.ln()).collect();
        let second = |i: usize| logw[i + 1] - 2.0 * logw[i] + logw[i - 1];
        assert!((second(50) - second(300)).abs() < 1e-9);
        // A mean outside the support cannot be matched.
        let outside: Vec<Vec<f64>> = grid
            .iter()
            .map(|x| vec![(x - 2.0) / 0.1, ((x - 2.0) / 0.1).powi(2) - 1.0])
            .collect();
        assert!(maximum_entropy(&outside, &|| Ok(())).unwrap().1 > 1e-3);
        // A cancellation requested during the solve stops it.
        let calls = std::cell::Cell::new(0);
        let cancelled = maximum_entropy(&phi, &|| {
            calls.set(calls.get() + 1);
            if calls.get() > 1 {
                fail_code("cancelled", "cancelled")
            } else {
                Ok(())
            }
        });
        assert_eq!(cancelled.unwrap_err().code, "cancelled");
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn systematic_resampling_follows_the_weights() {
        let selected = systematic(&[0.5, 0.25, 0.25, 0.0], 8, 0.5);
        assert_eq!(selected, vec![0, 0, 0, 0, 1, 1, 2, 2]);
    }
}
