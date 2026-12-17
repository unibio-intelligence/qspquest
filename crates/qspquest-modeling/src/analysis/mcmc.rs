//! Bayesian posterior sampling by adaptive random-walk Metropolis.
//!
//! The posterior combines bounded priors on model parameters (the parameter
//! distributions), log-uniform priors on fitted residual SDs, and the
//! residual-error likelihood of every experiment. Each coordinate is sampled
//! on an unbounded scale: its working value (natural or logarithmic) is
//! `low + (high - low) * sigmoid(z)`, and the log Jacobian of that map is
//! added to the target, so the bounds are never crossed.
//!
//! Each chain draws from its own random substream and adapts during warmup
//! only: the log proposal scale follows a Robbins–Monro recursion toward
//! acceptance 0.234, and the proposal covariance is re-estimated from the
//! chain's own draws at the ends of windows at 15, 30, 60 and 90 percent of
//! warmup. After warmup the proposal is fixed, so retained draws come from a
//! time-homogeneous Metropolis chain.
//!
//! Diagnostics follow Vehtari et al. (2021): rank-normalized split R-hat
//! (the larger of the bulk and folded values), bulk ESS from rank-normalized
//! split chains with Geyer's initial monotone sequence, and tail ESS from the
//! 5% and 95% quantile indicators.
use super::common::*;
use super::control::{after_simulating, boundary, Control};
use super::distributions::{self, Distribution};
use super::linalg;
use super::planning::OperationPlan;
use super::rng::{substream, Stream, RANDOM_STREAM};
use super::stats::{ndtri, quantiles};
use crate::document::CompiledDocument;
use serde_json::{json, Value};
use std::cell::Cell;
use std::sync::Arc;

pub const OPERATION: &str = "sample_posterior";

pub const POSTERIOR_ARGUMENTS: [&str; 16] = [
    "run",
    "observations",
    "experiments",
    "parameters",
    "error",
    "chains",
    "warmup",
    "samples",
    "thin",
    "initialization",
    "percentiles",
    "posterior_predictive",
    "seed",
    "workers",
    "max_simulations",
    "max_initialization_attempts",
];

pub const DEFAULT_MAX_SIMULATIONS: u64 = 200_000;

/// Largest retained draws times observation rows kept for predictive bands.
const MAX_PREDICTIVE_VALUES: usize = 5_000_000;
/// Largest number of sampled coordinates (parameters and fitted error SDs).
const MAX_DIMENSION: usize = 64;
/// Largest retained draws times sampled coordinates.
const MAX_RETAINED_DRAW_VALUES: usize = 10_000_000;
const TARGET_ACCEPTANCE: f64 = 0.234;
const WINDOWS: [f64; 4] = [0.15, 0.3, 0.6, 0.9];

struct Experiment {
    label: String,
    run: Value,
    observations: Value,
    /// Residual-error index of each observation row.
    errors: Vec<usize>,
    /// Result row, time and side of each observation at admission; observations
    /// match rows by index, so every evaluation must keep these coordinates.
    coordinates: Vec<(usize, f64, String)>,
}

struct OutputError {
    output: String,
    spec: ErrorSpec,
}

#[derive(Clone, Copy)]
enum Role {
    Parameter(usize),
    ErrorSd(usize, &'static str),
}

/// One sampled coordinate and its working-scale bounds.
struct Coordinate {
    name: String,
    unit: String,
    role: Role,
    low: f64,
    high: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Initialization {
    Prior,
    Initial,
}

pub(super) struct Posterior {
    distributions: Vec<Distribution>,
    errors: Vec<OutputError>,
    experiments: Vec<Experiment>,
    coordinates: Vec<Coordinate>,
    chains: usize,
    warmup: usize,
    samples: usize,
    thin: usize,
    initialization: Initialization,
    attempts: usize,
    percentiles: Vec<f64>,
    predictive: bool,
    seed: u64,
    workers: usize,
    max_simulations: u64,
    prepared: Vec<Value>,
}

impl Posterior {
    fn iterations(&self) -> usize {
        self.warmup + self.samples * self.thin
    }
    /// Simulations with one start evaluation per chain and no retries, in
    /// saturating 64-bit arithmetic: `usize` is 32 bits on the browser target.
    fn required(&self) -> u64 {
        let iterations = (self.samples as u64)
            .saturating_mul(self.thin as u64)
            .saturating_add(self.warmup as u64);
        (self.chains as u64)
            .saturating_mul(iterations.saturating_add(1))
            .saturating_mul(self.experiments.len() as u64)
    }
    fn rows(&self) -> usize {
        self.experiments.iter().map(|e| e.errors.len()).sum()
    }
}

/// The unit of the first observation of `output`; admission checked that
/// observation units equal the output's unit.
fn observation_unit(experiments: &[Experiment], output: &str) -> String {
    experiments
        .iter()
        .flat_map(|e| e.observations.as_array().into_iter().flatten())
        .find(|row| row.get("output").and_then(Value::as_str) == Some(output))
        .and_then(|row| row["value"]["unit"].as_str())
        .unwrap_or_default()
        .to_string()
}

fn observed_outputs(rows: &Value) -> Vec<String> {
    rows.as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.get("output").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_errors(value: &Value, outputs: &[String]) -> Result<Vec<OutputError>> {
    let mut distinct: Vec<String> = outputs.to_vec();
    distinct.sort();
    distinct.dedup();
    if value.is_object() {
        if distinct.len() != 1 {
            return fail("a single error model needs one observed output; give error as a list of {output, model, additive, proportional} for several outputs");
        }
        return Ok(vec![OutputError {
            output: distinct[0].clone(),
            spec: ErrorSpec::parse(value)?,
        }]);
    }
    let Some(items) = value.as_array() else {
        return fail("error must be an error model or a list of per-output error models");
    };
    let mut errors: Vec<OutputError> = Vec::new();
    for item in items {
        let Some(object) = item.as_object() else {
            return fail("each per-output error model must be an object with an output");
        };
        let output = object.get("output").and_then(Value::as_str).unwrap_or("");
        if !distinct.iter().any(|o| o == output) {
            return fail(format!("error model for {output:?} has no observations"));
        }
        if errors.iter().any(|e| e.output == output) {
            return fail(format!("output {output} has more than one error model"));
        }
        let mut rest = object.clone();
        rest.remove("output");
        errors.push(OutputError {
            output: output.to_string(),
            spec: ErrorSpec::parse(&Value::Object(rest))?,
        });
    }
    if let Some(missing) = distinct
        .iter()
        .find(|o| !errors.iter().any(|e| &e.output == *o))
    {
        return fail(format!("observed output {missing} has no error model"));
    }
    Ok(errors)
}

pub(super) fn admit(model: &Arc<CompiledDocument>, arguments: &Value) -> Result<Posterior> {
    let args = Arguments::new(arguments, &POSTERIOR_ARGUMENTS)?;
    let distributions = distributions::parse(args.required("parameters")?, true)?;
    let mut raw: Vec<(String, Value, Value)> = Vec::new();
    match (
        args.get("experiments"),
        args.get("run"),
        args.get("observations"),
    ) {
        (Some(items), None, None) => {
            let Some(items) = items.as_array().filter(|i| (1..=32).contains(&i.len())) else {
                return fail("experiments must list 1..32 {label, run, observations} records");
            };
            for item in items {
                let label = item.get("label").and_then(Value::as_str).unwrap_or("");
                let (Some(run), Some(rows)) = (item.get("run"), item.get("observations")) else {
                    return fail("each experiment needs a label, run and observations");
                };
                if label.is_empty() || raw.iter().any(|(l, _, _)| l == label) {
                    return fail("each experiment needs a distinct nonempty label");
                }
                if let Some(key) = item.as_object().and_then(|o| {
                    o.keys()
                        .find(|k| !["label", "run", "observations"].contains(&k.as_str()))
                        .cloned()
                }) {
                    return fail(format!("unknown experiment field {key}"));
                }
                raw.push((label.to_string(), run.clone(), rows.clone()));
            }
        }
        (None, Some(run), Some(rows)) => raw.push(("data".into(), run.clone(), rows.clone())),
        _ => return fail("give either run and observations, or experiments"),
    }
    let outputs: Vec<String> = raw
        .iter()
        .flat_map(|(_, _, rows)| observed_outputs(rows))
        .collect();
    let errors = parse_errors(args.required("error")?, &outputs)?;
    let specs: Vec<Spec> = distributions.iter().map(|d| d.spec.clone()).collect();
    let mut prepared = Vec::new();
    let mut experiments = Vec::new();
    for (index, (label, run, rows)) in raw.into_iter().enumerate() {
        let at = if args.get("experiments").is_some() {
            format!("/arguments/experiments/{index}/run")
        } else {
            "/arguments/run".into()
        };
        let (summary, grid) = super::planning::prepare_with_rows(
            model,
            &super::planning::Embedded {
                pointer: at.clone(),
                run: &run,
                observations: Some(&rows),
            },
            &specs,
            None,
        )?;
        prepared.push(summary);
        let row_errors: Vec<usize> = observed_outputs(&rows)
            .iter()
            .map(|o| errors.iter().position(|e| &e.output == o).expect("checked"))
            .collect();
        // A lognormal likelihood is undefined for a non-positive value or
        // quantification limit whatever the parameters; refuse it here rather
        // than failing every initialization attempt.
        for (r, row) in rows.as_array().into_iter().flatten().enumerate() {
            let value = row["value"]["value"].as_f64().unwrap_or(f64::NAN);
            if errors[row_errors[r]].spec.lognormal && !(value > 0.0) {
                return fail(format!(
                    "observation {r} of {} has value {value}, but its output uses lognormal error, which needs positive values",
                    errors[row_errors[r]].output
                ));
            }
        }
        let coordinates = rows
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                let r = row["row"].as_u64().expect("validated") as usize;
                (r, grid[r].0, grid[r].1.clone())
            })
            .collect();
        experiments.push(Experiment {
            label,
            run,
            observations: rows,
            errors: row_errors,
            coordinates,
        });
    }
    let mut coordinates: Vec<Coordinate> = distributions
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let (low, high) = d.working_bounds();
            Coordinate {
                name: d.spec.name.clone(),
                unit: d.spec.unit.clone(),
                role: Role::Parameter(i),
                low,
                high,
            }
        })
        .collect();
    for (i, error) in errors.iter().enumerate() {
        for key in error.spec.fitted_keys() {
            let (lower, upper) = error.spec.sd(key).bounds();
            if !(upper.ln() > lower.ln()) {
                return fail(format!(
                    "fitted {key} SD bounds [{lower}, {upper}] for {} are too close to sample on a log scale",
                    error.output
                ));
            }
            coordinates.push(Coordinate {
                name: format!("error.{}.{key}", error.output),
                // Additive SDs are in observation units (equal to the output
                // units); proportional and lognormal SDs are dimensionless.
                unit: if key == "additive" && !error.spec.lognormal {
                    observation_unit(&experiments, &error.output)
                } else {
                    "1".into()
                },
                role: Role::ErrorSd(i, key),
                low: lower.ln(),
                high: upper.ln(),
            });
        }
    }
    let initialization = match args.string("initialization", "prior")?.as_str() {
        "prior" => Initialization::Prior,
        "initial" => Initialization::Initial,
        _ => return fail("initialization must be prior or initial"),
    };
    let percentiles = match args.get("percentiles") {
        None => vec![0.025, 0.5, 0.975],
        v => super::exposure::percentiles(v)?,
    };
    let posterior = Posterior {
        distributions,
        errors,
        experiments,
        coordinates,
        chains: args.int("chains", 4, 1, 16)? as usize,
        warmup: args.int("warmup", 1000, 100, 100_000)? as usize,
        samples: args.int("samples", 1000, 100, 100_000)? as usize,
        thin: args.int("thin", 1, 1, 100)? as usize,
        initialization,
        attempts: args.int("max_initialization_attempts", 20, 1, 1000)? as usize,
        percentiles,
        predictive: args.boolean("posterior_predictive", true)?,
        seed: args.int("seed", 1009, 0, MAX_SEED)?,
        workers: args.int("workers", 1, 1, 8)? as usize,
        max_simulations: args.int("max_simulations", DEFAULT_MAX_SIMULATIONS, 1, 1_000_000)?,
        prepared,
    };
    // Memory scales with the sampled dimension (dense proposal covariance)
    // and with the values retained per draw, which the simulation budget
    // does not bound.
    let dimension = posterior.coordinates.len();
    if dimension > MAX_DIMENSION {
        return fail_code(
            format!(
                "{OPERATION} samples {dimension} coordinates (parameters and fitted error SDs), more than {MAX_DIMENSION}"
            ),
            "budget",
        );
    }
    let retained = posterior.chains * posterior.samples * dimension;
    if retained > MAX_RETAINED_DRAW_VALUES {
        return fail_code(
            format!(
                "{OPERATION} would retain {retained} draw values ({} chains x {} samples x {dimension} coordinates), more than {MAX_RETAINED_DRAW_VALUES}; reduce samples or chains",
                posterior.chains, posterior.samples
            ),
            "budget",
        );
    }
    if posterior.required() > posterior.max_simulations {
        return fail_code(
            format!(
                "{OPERATION} needs at least {} simulations ({} chains x {} iterations plus one start per chain, x {} experiments), more than max_simulations {}",
                posterior.required(),
                posterior.chains,
                posterior.iterations(),
                posterior.experiments.len(),
                posterior.max_simulations
            ),
            "budget",
        );
    }
    Ok(posterior)
}

pub(super) fn plan(model: &Arc<CompiledDocument>, arguments: &Value) -> Result<OperationPlan> {
    let posterior = admit(model, arguments)?;
    Ok(OperationPlan {
        stochastic: true,
        max_simulations: posterior.max_simulations,
        required: Some(posterior.required()),
        controls: json!({
            "seed": posterior.seed,
            "workers": posterior.workers,
            "chains": posterior.chains,
            "warmup": posterior.warmup,
            "samples": posterior.samples,
            "thin": posterior.thin,
            "sampled_coordinates": posterior.coordinates.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
        }),
        parameters: posterior
            .distributions
            .iter()
            .map(Distribution::describe)
            .collect(),
        readouts: Vec::new(),
        runs: posterior.prepared,
    })
}

fn softplus(x: f64) -> f64 {
    x.max(0.0) + (-x.abs()).exp().ln_1p()
}

fn sigmoid(z: f64) -> f64 {
    if z >= 0.0 {
        1.0 / (1.0 + (-z).exp())
    } else {
        let e = z.exp();
        e / (1.0 + e)
    }
}

impl Posterior {
    fn working(&self, z: &[f64]) -> Vec<f64> {
        self.coordinates
            .iter()
            .zip(z)
            .map(|(c, z)| c.low + (c.high - c.low) * sigmoid(*z))
            .collect()
    }

    fn unbounded(&self, working: &[f64]) -> Vec<f64> {
        self.coordinates
            .iter()
            .zip(working)
            .map(|(c, y)| {
                let u = ((y - c.low) / (c.high - c.low)).clamp(1e-12, 1.0 - 1e-12);
                (u / (1.0 - u)).ln()
            })
            .collect()
    }

    /// Natural values: model parameters, then fitted SDs.
    fn natural(&self, z: &[f64]) -> Vec<f64> {
        self.coordinates
            .iter()
            .zip(self.working(z))
            .map(|(c, y)| match c.role {
                Role::Parameter(i) => self.distributions[i].value_at_working(y),
                Role::ErrorSd(..) => y.exp(),
            })
            .collect()
    }

    /// Posterior log density of the natural values at sampler point `z`, from
    /// the sampler's target there: removes the logit Jacobian and, for
    /// log-scale coordinates, the log transform's. Computed from `z` itself,
    /// since the natural values cannot recover `z` exactly near a bound.
    fn natural_log_posterior(&self, log_target: f64, z: &[f64]) -> f64 {
        let working = self.working(z);
        let mut adjustment = 0.0;
        for ((c, y), z) in self.coordinates.iter().zip(&working).zip(z) {
            let logarithmic = match c.role {
                Role::Parameter(i) => self.distributions[i].logarithmic(),
                Role::ErrorSd(..) => true,
            };
            if logarithmic {
                adjustment += y;
            }
            adjustment += -softplus(-z) - softplus(*z);
        }
        log_target - adjustment
    }

    /// Log prior plus log Jacobian on the unbounded scale, up to a constant.
    fn log_prior(&self, z: &[f64]) -> f64 {
        let working = self.working(z);
        let mut total = 0.0;
        for ((c, y), z) in self.coordinates.iter().zip(&working).zip(z) {
            if let Role::Parameter(i) = c.role {
                total += self.distributions[i].log_density_working(*y);
            }
            total += -softplus(-z) - softplus(*z);
        }
        total
    }

    /// Log posterior and the predictions of every observation row. `None`
    /// when a simulation or the likelihood fails recoverably.
    fn evaluate(
        &self,
        model: &Arc<CompiledDocument>,
        budget: &Budget,
        charged: &Cell<usize>,
        evaluation_failures: &Cell<usize>,
        z: &[f64],
    ) -> Result<Option<(f64, Vec<f64>)>> {
        let prior = self.log_prior(z);
        if !prior.is_finite() {
            return Ok(None);
        }
        let values = self.natural(z);
        let mut errors: Vec<ErrorValues> = self.errors.iter().map(|e| e.spec.initial()).collect();
        for (c, v) in self.coordinates.iter().zip(&values) {
            if let Role::ErrorSd(i, key) = c.role {
                errors[i].set(key, *v);
            }
        }
        let specs: Vec<(&Spec, f64)> = self
            .distributions
            .iter()
            .zip(&values)
            .map(|(d, v)| (&d.spec, *v))
            .collect();
        let mut nll = 0.0;
        let mut predictions = Vec::with_capacity(self.rows());
        for experiment in &self.experiments {
            let attempt = (|| -> Result<Observed> {
                let request = bind(&experiment.run, &specs)?;
                charged.set(charged.get() + 1);
                let result = budget.run(model, &request)?;
                // Checked before extracting observations: a missing row would
                // otherwise be an ordinary rejection and silently remove this
                // region from the posterior.
                for &(row, time, ref side) in &experiment.coordinates {
                    let found = result.times.get(row).zip(result.sides.get(row));
                    if found != Some((&time, side)) {
                        let now =
                            found.map_or("no row".to_string(), |(t, s)| format!("time {t} ({s})"));
                        return fail_code(
                            format!(
                                "experiment {:?}: a sampled parameter moves observation row {row} from time {time} ({side}) to {now}; use fixed observation times away from events",
                                experiment.label
                            ),
                            "unsupported",
                        );
                    }
                }
                observations(&result, &experiment.observations)
            })();
            // The point is inside the prior's support, so a recoverable
            // failure to evaluate it (solver, domain, invariant, per-run budget
            // or likelihood)
            // removes it from the posterior without evidence that its density
            // is low. It is rejected but counted, and any such failure fails
            // the diagnostics.
            let observed = match attempt {
                Ok(o) => o,
                Err(error) if sampled_trial_failure(&error) => {
                    evaluation_failures.set(evaluation_failures.get() + 1);
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
            for (k, error) in errors.iter().enumerate() {
                let rows: Vec<usize> = (0..experiment.errors.len())
                    .filter(|&r| experiment.errors[r] == k)
                    .collect();
                if rows.is_empty() {
                    continue;
                }
                let pick = |v: &[f64]| rows.iter().map(|&r| v[r]).collect::<Vec<f64>>();
                let censored: Vec<bool> = rows.iter().map(|&r| observed.censored[r]).collect();
                match likelihood(
                    &pick(&observed.y),
                    &pick(&observed.prediction),
                    &censored,
                    error,
                ) {
                    Ok(l) => nll += l.value,
                    Err(e) if recoverable(&e) => {
                        evaluation_failures.set(evaluation_failures.get() + 1);
                        return Ok(None);
                    }
                    Err(e) => return Err(e),
                }
            }
            predictions.extend(observed.prediction);
        }
        let value = prior - nll;
        if value == f64::NEG_INFINITY {
            // Finite contributions whose sum overflows: the density is below
            // anything representable, and Metropolis rejects it as it would
            // any vanishing density, so no region is lost.
            return Ok(None);
        }
        if !value.is_finite() {
            // NaN or +inf: the point could not be evaluated.
            evaluation_failures.set(evaluation_failures.get() + 1);
            return Ok(None);
        }
        Ok(Some((value, predictions)))
    }
}

/// Log density and extra record at a point, or `None` to reject it.
pub(super) type Target<'a> = dyn FnMut(&[f64]) -> Result<Option<(f64, Vec<f64>)>> + 'a;

/// Sampler settings shared by every chain.
#[derive(Clone, Copy)]
pub(super) struct Settings {
    pub warmup: usize,
    pub samples: usize,
    pub thin: usize,
}

/// Output of one chain, on the unbounded scale.
#[derive(Clone, Debug, Default)]
pub(super) struct ChainOutput {
    pub draws: Vec<Vec<f64>>,
    pub log_posterior: Vec<f64>,
    pub extras: Vec<Vec<f64>>,
    pub accepted_warmup: usize,
    pub accepted_sampling: usize,
    pub failures: usize,
    pub scale: f64,
}

/// Run one adaptive Metropolis chain from `start` with value `current`.
/// `target` returns the log density and an extra record, or `None` for a
/// recoverable failure, which rejects the proposal.
pub(super) fn run_chain(
    start: Vec<f64>,
    current: (f64, Vec<f64>),
    target: &mut Target<'_>,
    stream: &mut Stream,
    settings: Settings,
    keep_extras: bool,
) -> Result<ChainOutput> {
    let d = start.len();
    let base = (2.38 / (d as f64).sqrt()).ln();
    let mut log_scale = base + 0.1_f64.ln();
    let mut chol = linalg::identity(d);
    let mut z = start;
    let (mut lp, mut extra) = current;
    let mut out = ChainOutput::default();
    let boundaries: Vec<usize> = WINDOWS
        .iter()
        .map(|f| (f * settings.warmup as f64).round() as usize)
        .collect();
    let mut window: Vec<Vec<f64>> = Vec::new();
    let mut since_reset = 0usize;
    let total = settings.warmup + settings.samples * settings.thin;
    for iteration in 0..total {
        let warm = iteration < settings.warmup;
        let noise = stream.normals(d);
        let step = linalg::mat_vec(&chol, &noise);
        let scale = log_scale.exp();
        let proposal: Vec<f64> = z.iter().zip(&step).map(|(a, b)| a + scale * b).collect();
        let u = stream.uniform();
        let evaluated = target(&proposal)?;
        let mut probability = 0.0;
        match evaluated {
            None => out.failures += 1,
            Some((proposed, proposed_extra)) => {
                let delta = proposed - lp;
                probability = delta.min(0.0).exp();
                if u.ln() < delta {
                    z = proposal;
                    lp = proposed;
                    extra = proposed_extra;
                    if warm {
                        out.accepted_warmup += 1;
                    } else {
                        out.accepted_sampling += 1;
                    }
                }
            }
        }
        if warm {
            since_reset += 1;
            log_scale += (since_reset as f64 + 10.0).powf(-0.6) * (probability - TARGET_ACCEPTANCE);
            window.push(z.clone());
            if boundaries.contains(&(iteration + 1)) && window.len() > d + 2 {
                let n = window.len() as f64;
                let mean: Vec<f64> = (0..d)
                    .map(|j| window.iter().map(|w| w[j]).sum::<f64>() / n)
                    .collect();
                let mut cov = vec![vec![0.0; d]; d];
                for w in &window {
                    for a in 0..d {
                        for b in 0..d {
                            cov[a][b] += (w[a] - mean[a]) * (w[b] - mean[b]) / (n - 1.0);
                        }
                    }
                }
                // Shrink toward a small multiple of the identity.
                for (a, row) in cov.iter_mut().enumerate() {
                    for (b, value) in row.iter_mut().enumerate() {
                        *value *= n / (n + 5.0);
                        if a == b {
                            *value += 1e-3 * 5.0 / (n + 5.0);
                        }
                    }
                }
                if let Some(l) = linalg::cholesky(&cov) {
                    chol = l;
                    log_scale = base;
                    since_reset = 0;
                }
                window.clear();
            }
        } else if (iteration - settings.warmup + 1).is_multiple_of(settings.thin) {
            out.draws.push(z.clone());
            out.log_posterior.push(lp);
            if keep_extras {
                out.extras.push(extra.clone());
            }
        }
    }
    out.scale = log_scale.exp();
    Ok(out)
}

/// Split each chain into halves, dropping a middle draw of odd chains.
fn split(chains: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let mut halves = Vec::with_capacity(2 * chains.len());
    for chain in chains {
        let half = chain.len() / 2;
        halves.push(chain[..half].to_vec());
        halves.push(chain[chain.len() - half..].to_vec());
    }
    halves
}

fn rank_normalize(chains: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let pooled: Vec<f64> = chains.iter().flatten().copied().collect();
    let total = pooled.len() as f64;
    let mut order: Vec<usize> = (0..pooled.len()).collect();
    order.sort_by(|&a, &b| pooled[a].total_cmp(&pooled[b]));
    let mut rank = vec![0.0; pooled.len()];
    let mut start = 0;
    while start < order.len() {
        let mut end = start + 1;
        while end < order.len() && pooled[order[end]] == pooled[order[start]] {
            end += 1;
        }
        for &i in &order[start..end] {
            rank[i] = (start + end + 1) as f64 / 2.0;
        }
        start = end;
    }
    let mut position = 0;
    chains
        .iter()
        .map(|chain| {
            chain
                .iter()
                .map(|_| {
                    let r = rank[position];
                    position += 1;
                    ndtri((r - 0.375) / (total + 0.25))
                })
                .collect()
        })
        .collect()
}

/// Classic potential scale reduction of equal-length chains.
fn rhat(chains: &[Vec<f64>]) -> f64 {
    let n = chains[0].len() as f64;
    let means: Vec<f64> = chains.iter().map(|c| super::stats::mean(c)).collect();
    let within = chains
        .iter()
        .map(|c| super::stats::variance(c, 1))
        .sum::<f64>()
        / chains.len() as f64;
    let between = super::stats::variance(&means, 1);
    ((n - 1.0) / n * within + between).sqrt() / within.sqrt()
}

/// Effective sample size of equal-length chains: multi-chain autocorrelation
/// with Geyer's initial positive and monotone sequence.
fn ess(chains: &[Vec<f64>]) -> f64 {
    let m = chains.len();
    let n = chains[0].len();
    let means: Vec<f64> = chains.iter().map(|c| super::stats::mean(c)).collect();
    // Mean over chains of each chain's autocovariance, for every lag at once:
    // direct sums per lag are quadratic in the chain length when mixing is poor.
    let mut sums = vec![0.0; n];
    for (c, mu) in chains.iter().zip(&means) {
        for (sum, value) in sums.iter_mut().zip(super::stats::autocovariances(c, *mu)) {
            *sum += value / m as f64;
        }
    }
    let autocovariance = |lag: usize| -> f64 { sums[lag] };
    let mean_variance = autocovariance(0) * n as f64 / (n as f64 - 1.0);
    let mut variance_plus = mean_variance * (n as f64 - 1.0) / n as f64;
    if m > 1 {
        variance_plus += super::stats::variance(&means, 1);
    }
    if !(variance_plus > 0.0) {
        return f64::NAN;
    }
    let rho = |lag: usize| 1.0 - (mean_variance - autocovariance(lag)) / variance_plus;
    let mut tau = -1.0;
    let mut previous = f64::INFINITY;
    let mut lag = 0;
    while lag + 1 < n {
        let pair = if lag == 0 { 1.0 } else { rho(lag) } + rho(lag + 1);
        if pair <= 0.0 {
            break;
        }
        let pair = pair.min(previous);
        tau += 2.0 * pair;
        previous = pair;
        lag += 2;
    }
    let draws = (m * n) as f64;
    draws / tau.max(1.0 / draws.log10())
}

/// Rank-normalized split R-hat, bulk ESS and tail ESS of one quantity.
pub(super) fn convergence(chains: &[Vec<f64>]) -> (f64, f64, f64) {
    let halves = split(chains);
    let pooled: Vec<f64> = chains.iter().flatten().copied().collect();
    let median = super::stats::median(&pooled);
    let folded: Vec<Vec<f64>> = halves
        .iter()
        .map(|c| c.iter().map(|v| (v - median).abs()).collect())
        .collect();
    let bulk = rhat(&rank_normalize(&halves));
    let tail = rhat(&rank_normalize(&folded));
    let r = if bulk.is_finite() && tail.is_finite() {
        bulk.max(tail)
    } else {
        f64::NAN
    };
    let ess_bulk = ess(&rank_normalize(&halves));
    let q = quantiles(&pooled, &[0.05, 0.95]);
    let indicator = |cut: f64| -> Vec<Vec<f64>> {
        halves
            .iter()
            .map(|c| {
                c.iter()
                    .map(|v| if *v <= cut { 1.0 } else { 0.0 })
                    .collect()
            })
            .collect()
    };
    // f64::min would discard an undefined (constant-indicator) tail.
    let (low, high) = (ess(&indicator(q[0])), ess(&indicator(q[1])));
    let ess_tail = if low.is_nan() || high.is_nan() {
        f64::NAN
    } else {
        low.min(high)
    };
    (r, ess_bulk, ess_tail)
}

fn number_or_null(v: f64) -> Value {
    if v.is_finite() {
        json!(v)
    } else {
        Value::Null
    }
}

/// One completed chain in natural units, as retained in checkpoints.
struct Chain {
    stream_id: String,
    start: Vec<f64>,
    values: Vec<Vec<f64>>,
    log_posterior: Vec<f64>,
    /// Posterior log density of each draw's natural values.
    log_density: Vec<f64>,
    predictions: Vec<Vec<f64>>,
    accepted_warmup: usize,
    accepted_sampling: usize,
    failures: usize,
    /// Points inside the prior's support that could not be evaluated,
    /// including those met while searching for a start.
    evaluation_failures: usize,
    attempts: usize,
    scale: f64,
    /// Simulations this chain charged, including initialization attempts.
    simulations: usize,
}

impl Chain {
    fn to_value(&self) -> Value {
        json!({
            "stream_id": self.stream_id,
            "start": self.start,
            "values": self.values,
            "log_posterior": self.log_posterior,
            "log_density": self.log_density,
            "predictions": self.predictions,
            "accepted_warmup": self.accepted_warmup,
            "accepted_sampling": self.accepted_sampling,
            "failures": self.failures,
            "evaluation_failures": self.evaluation_failures,
            "initialization_attempts": self.attempts,
            "scale": self.scale,
            "simulations": self.simulations,
        })
    }
    fn from_value(value: &Value) -> Option<Self> {
        let count = |key: &str| value.get(key).and_then(Value::as_u64).map(|v| v as usize);
        Some(Self {
            stream_id: value.get("stream_id")?.as_str()?.to_string(),
            start: numbers(value.get("start")?, "start").ok()?,
            values: matrix(value.get("values")?, "values").ok()?,
            log_posterior: numbers(value.get("log_posterior")?, "log_posterior").ok()?,
            log_density: numbers(value.get("log_density")?, "log_density").ok()?,
            predictions: matrix(value.get("predictions")?, "predictions").ok()?,
            accepted_warmup: count("accepted_warmup")?,
            accepted_sampling: count("accepted_sampling")?,
            failures: count("failures")?,
            evaluation_failures: count("evaluation_failures")?,
            attempts: count("initialization_attempts")?,
            scale: value.get("scale")?.as_f64()?,
            simulations: count("simulations")?,
        })
    }
}

/// Convergence criteria of the result status. NaN diagnostics (for example
/// a constant chain) fail. A point inside the prior's support that could not
/// be evaluated removes a region from the posterior without evidence that its
/// density is low, so any such failure also fails.
fn diagnostics_pass(
    max_rhat: f64,
    min_bulk: f64,
    min_tail: f64,
    needed: f64,
    evaluation_failures: usize,
) -> bool {
    max_rhat <= 1.01 && min_bulk >= needed && min_tail >= needed && evaluation_failures == 0
}

/// Sample the posterior; see the module documentation.
pub fn sample_posterior(
    model: &Arc<CompiledDocument>,
    arguments: &Value,
    control: &mut dyn Control,
) -> Result<Value> {
    let posterior = admit(model, arguments)?;
    let d = posterior.coordinates.len();
    let rows = posterior.rows();
    let mut warnings: Vec<String> = Vec::new();
    let keep_predictions = posterior.predictive
        && (posterior.chains as u64)
            .saturating_mul(posterior.samples as u64)
            .saturating_mul(rows as u64)
            <= MAX_PREDICTIVE_VALUES as u64;
    if posterior.predictive && !keep_predictions {
        warnings.push(format!(
            "posterior predictive bands were skipped: retained draws times observation rows exceeds {MAX_PREDICTIVE_VALUES}"
        ));
    }
    let budget = Budget::new(posterior.max_simulations, control.cancel_flag())?;
    let mut context_inputs = arguments.clone();
    context_inputs
        .as_object_mut()
        .expect("object")
        .remove("workers");
    context_inputs["seed"] = json!(posterior.seed.to_string());
    let request_identity = identity(model, &context_inputs)?;
    let context = json!({"request": request_identity, "build": build_identity(), "random_stream": RANDOM_STREAM});
    let settings = Settings {
        warmup: posterior.warmup,
        samples: posterior.samples,
        thin: posterior.thin,
    };
    let mut completed: Vec<Chain> = Vec::new();
    if let Some(saved) = control.start(OPERATION, &context)? {
        let invalid = || AnalysisError::new("checkpoint", "posterior checkpoint state is invalid");
        let chains = saved
            .get("chains")
            .and_then(Value::as_array)
            .ok_or_else(invalid)?;
        if chains.len() > posterior.chains {
            return Err(invalid());
        }
        for (c, value) in chains.iter().enumerate() {
            let chain = Chain::from_value(value).ok_or_else(invalid)?;
            let predictions = if keep_predictions {
                posterior.samples
            } else {
                0
            };
            if chain.stream_id != substream(posterior.seed, OPERATION, c as u64).id
                || chain.start.len() != d
                || chain.values.len() != posterior.samples
                || chain.values.iter().any(|v| v.len() != d)
                || chain.log_posterior.len() != posterior.samples
                || chain.log_density.len() != posterior.samples
                || chain.predictions.len() != predictions
                || chain.predictions.iter().any(|p| p.len() != rows)
                || chain.attempts == 0
                || chain.attempts > posterior.attempts
            {
                return Err(invalid());
            }
            completed.push(chain);
        }
        let committed: usize = completed.iter().map(|c| c.simulations).sum();
        if saved.get("simulations").and_then(Value::as_u64) != Some(committed as u64) {
            return Err(invalid());
        }
        budget.restore(saved.get("simulations"))?;
    }
    let execute = |c: usize| -> Result<Chain> {
        let unit = substream(posterior.seed, OPERATION, c as u64);
        let mut stream = unit.stream;
        let charged = Cell::new(0);
        let evaluation_failures = Cell::new(0);
        let mut start = None;
        let mut attempts = 0;
        while start.is_none() && attempts < posterior.attempts {
            attempts += 1;
            let working: Vec<f64> = match posterior.initialization {
                Initialization::Prior => posterior
                    .coordinates
                    .iter()
                    .map(|coordinate| match coordinate.role {
                        Role::Parameter(i) => posterior.distributions[i]
                            .to_working(posterior.distributions[i].quantile(stream.uniform())),
                        Role::ErrorSd(..) => {
                            coordinate.low + (coordinate.high - coordinate.low) * stream.uniform()
                        }
                    })
                    .collect(),
                Initialization::Initial => posterior
                    .coordinates
                    .iter()
                    .map(|coordinate| match coordinate.role {
                        Role::Parameter(i) => posterior.distributions[i]
                            .to_working(posterior.distributions[i].spec.initial),
                        Role::ErrorSd(e, key) => posterior.errors[e].spec.sd(key).start().ln(),
                    })
                    .collect(),
            };
            let mut z = posterior.unbounded(&working);
            if posterior.initialization == Initialization::Initial {
                for (value, noise) in z.iter_mut().zip(stream.normals(d)) {
                    *value += 0.1 * noise;
                }
            }
            if let Some(value) =
                posterior.evaluate(model, &budget, &charged, &evaluation_failures, &z)?
            {
                start = Some((z, value));
            }
        }
        let Some((z, value)) = start else {
            return fail_code(
                format!("chain {c} found no starting point with a finite posterior in {attempts} attempts; narrow the bounds or use initialization initial"),
                "domain",
            );
        };
        let start_values = posterior.natural(&z);
        let mut target =
            |z: &[f64]| posterior.evaluate(model, &budget, &charged, &evaluation_failures, z);
        let out = run_chain(
            z,
            value,
            &mut target,
            &mut stream,
            settings,
            keep_predictions,
        )?;
        Ok(Chain {
            stream_id: unit.id,
            start: start_values,
            values: out.draws.iter().map(|z| posterior.natural(z)).collect(),
            log_density: out
                .draws
                .iter()
                .zip(&out.log_posterior)
                .map(|(z, lp)| posterior.natural_log_posterior(*lp, z))
                .collect(),
            log_posterior: out.log_posterior,
            predictions: out.extras,
            accepted_warmup: out.accepted_warmup,
            accepted_sampling: out.accepted_sampling,
            failures: out.failures,
            evaluation_failures: evaluation_failures.get(),
            attempts,
            scale: out.scale,
            simulations: charged.get(),
        })
    };
    // A checkpoint charges only completed chains. A chain interrupted by
    // cancellation reruns from its start with the same draws on resume, so
    // charging its partial work too would make a resumed request exceed the
    // budget it was admitted under.
    let state = |completed: &[Chain]| -> Value {
        let used: usize = completed.iter().map(|c| c.simulations).sum();
        json!({"chains": completed.iter().map(Chain::to_value).collect::<Vec<_>>(), "simulations": used})
    };
    let first = completed.len();
    let outcome = super::work::ordered(
        (first..posterior.chains).collect(),
        posterior.workers,
        &execute,
        &mut |chain| {
            completed.push(chain);
            let done = completed.len();
            boundary(
                control,
                OPERATION,
                done,
                posterior.chains,
                budget.used(),
                budget.maximum,
                done == posterior.chains,
                || state(&completed),
            )
        },
    );
    if let Err(error) = outcome {
        if error.code == "cancelled" || error.code == "budget" {
            control.retain(state(&completed))?;
        }
        return Err(error);
    }
    // Summaries per coordinate over all chains.
    let mut summaries = Vec::new();
    let mut max_rhat: f64 = 0.0;
    let mut min_bulk = f64::INFINITY;
    let mut min_tail = f64::INFINITY;
    for (j, coordinate) in posterior.coordinates.iter().enumerate() {
        // Diagnostics run after the last simulation boundary; keep the chains
        // if cancelled here.
        after_simulating(&budget, control, || state(&completed))?;
        let chains: Vec<Vec<f64>> = completed
            .iter()
            .map(|c| c.values.iter().map(|v| v[j]).collect())
            .collect();
        let pooled: Vec<f64> = chains.iter().flatten().copied().collect();
        let (r, bulk, tail) = convergence(&chains);
        // A NaN R-hat stays NaN: f64::max would discard it.
        max_rhat = if r.is_finite() && !max_rhat.is_nan() {
            max_rhat.max(r)
        } else {
            f64::NAN
        };
        min_bulk = min_bulk.min(if bulk.is_finite() { bulk } else { 0.0 });
        min_tail = min_tail.min(if tail.is_finite() { tail } else { 0.0 });
        let (mean, sd) = super::stats::mean_sd(&pooled, None);
        // ESS is scale invariant; an exact power-of-two rescaling keeps its
        // autocovariances representable for very large or small draws.
        let magnitude = pooled.iter().fold(0.0_f64, |a, v| a.max(v.abs()));
        let unit = if magnitude > 0.0 && magnitude.is_finite() {
            super::stats::binary_scale(magnitude)
        } else {
            1.0
        };
        let rescaled: Vec<Vec<f64>> = chains
            .iter()
            .map(|c| c.iter().map(|v| v / unit).collect())
            .collect();
        let median = super::stats::median(&pooled);
        // Judge closeness to a bound on the working (sampling) scale.
        let working = match coordinate.role {
            Role::Parameter(i) => posterior.distributions[i].to_working(median),
            Role::ErrorSd(..) => median.ln(),
        };
        if (working - coordinate.low).min(coordinate.high - working)
            < 0.01 * (coordinate.high - coordinate.low)
        {
            warnings.push(format!(
                "the posterior median of {} lies within 1% of a bound on its sampling scale; the bound, not the data, may be determining it",
                coordinate.name
            ));
        }
        summaries.push(json!({
            "name": coordinate.name,
            "unit": coordinate.unit,
            "mean": mean,
            "sd": sd,
            "percentiles": posterior.percentiles,
            "values": quantiles(&pooled, &posterior.percentiles),
            "rhat": number_or_null(r),
            "ess_bulk": number_or_null(bulk),
            "ess_tail": number_or_null(tail),
            // Vehtari et al. define the mean's MCSE with the ESS of the
            // untransformed draws, not the rank-normalized bulk ESS.
            "mcse_mean": number_or_null(sd / ess(&split(&rescaled)).sqrt()),
        }));
    }
    let needed = 100.0 * posterior.chains as f64;
    let evaluation_failures: usize = completed.iter().map(|c| c.evaluation_failures).sum();
    // Split R-hat of one chain compares its halves, not independent chains,
    // so a single chain cannot pass.
    let converged = posterior.chains > 1
        && diagnostics_pass(max_rhat, min_bulk, min_tail, needed, evaluation_failures);
    if posterior.chains == 1 {
        warnings.push(
            "a single chain cannot show that independent chains agree (its R-hat compares the two halves of one trajectory), so the diagnostics are reported as failed; run at least two chains".to_string(),
        );
    }
    if evaluation_failures > 0 {
        warnings.push(format!(
            "{evaluation_failures} points inside the prior bounds could not be evaluated (solver, domain, invariant, per-run budget or likelihood failures) and were rejected; the posterior may be missing those regions, so the diagnostics are reported as failed. Tighten solver tolerances, raise the solver budget or narrow the bounds"
        ));
    }
    if !(max_rhat <= 1.01) {
        warnings.push(format!(
            "largest R-hat {max_rhat:.3} exceeds 1.01; the chains disagree. Run longer warmup and samples, or check identifiability"
        ));
    }
    if !(min_bulk >= needed && min_tail >= needed) {
        warnings.push(format!(
            "smallest effective sample size (bulk {min_bulk:.0}, tail {min_tail:.0}) is below 100 per chain; increase samples"
        ));
    }
    let chains: Vec<Value> = completed
        .iter()
        .enumerate()
        .map(|(c, chain)| {
            let acceptance =
                chain.accepted_sampling as f64 / (posterior.samples * posterior.thin) as f64;
            if !(0.05..=0.7).contains(&acceptance) {
                warnings.push(format!(
                    "chain {c} accepted {:.1}% of proposals after warmup; mixing may be poor",
                    100.0 * acceptance
                ));
            }
            json!({
                "chain": c,
                "stream_id": chain.stream_id,
                "start": chain.start,
                "initialization_attempts": chain.attempts,
                "acceptance_warmup": chain.accepted_warmup as f64 / posterior.warmup as f64,
                "acceptance": acceptance,
                "failed_proposals": chain.failures,
                "evaluation_failures": chain.evaluation_failures,
                "final_scale": chain.scale,
                "draws": chain.values,
                "log_target": chain.log_posterior,
            })
        })
        .collect();
    // Highest posterior density draw retained, by density in the reported
    // (natural) units rather than the sampler's transformed target.
    let density = |c: usize, i: usize| completed[c].log_density[i];
    let (best_chain, best_draw) = completed
        .iter()
        .enumerate()
        .flat_map(|(c, chain)| (0..chain.values.len()).map(move |i| (c, i)))
        .max_by(|a, b| density(a.0, a.1).total_cmp(&density(b.0, b.1)))
        .expect("at least one draw");
    let best = &completed[best_chain].values[best_draw];
    let n_parameters = posterior.distributions.len();
    let model_specs: Vec<Spec> = posterior
        .distributions
        .iter()
        .map(|d| d.spec.clone())
        .collect();
    let pooled_draws: Vec<&[f64]> = completed
        .iter()
        .flat_map(|c| c.values.iter().map(|v| &v[..n_parameters]))
        .collect();
    // The handoff to compare_regimens drops this result's status and
    // warnings, so it is offered only when the diagnostics pass;
    // chain_records keep every draw for diagnosis.
    let parameter_draws = if converged {
        super::exposure::regimen_parameter_draws(&model_specs, &pooled_draws, &mut warnings)
    } else {
        warnings.push(
            "parameter_draws is empty because the diagnostics failed; the draws remain in chain_records for diagnosis".to_string(),
        );
        Vec::new()
    };
    let predictive = if keep_predictions {
        let mut records = Vec::new();
        let mut offset = 0;
        for experiment in &posterior.experiments {
            let rows_of = experiment.observations.as_array().expect("validated");
            for (r, row) in rows_of.iter().enumerate() {
                after_simulating(&budget, control, || state(&completed))?;
                let values: Vec<f64> = completed
                    .iter()
                    .flat_map(|c| c.predictions.iter().map(move |p| p[offset + r]))
                    .collect();
                records.push(json!({
                    "experiment": experiment.label,
                    "row": row["row"],
                    "output": row["output"],
                    "unit": row["value"]["unit"],
                    "observed": row["value"]["value"],
                    "censoring": row.get("censoring").cloned().unwrap_or(Value::Null),
                    "prediction_percentiles": quantiles(&values, &posterior.percentiles),
                }));
            }
            offset += rows_of.len();
        }
        json!({"percentiles": posterior.percentiles, "kind": "model_prediction_without_residual_error", "rows": records})
    } else {
        Value::Null
    };
    let mut identity = request_identity;
    identity["native"] = Value::Null;
    identity["build"] = build_identity();
    let result = json!({
        "schema": "qspquest.posterior/v0.1",
        "method": {
            "sampler": "adaptive_random_walk_metropolis",
            "target_acceptance": TARGET_ACCEPTANCE,
            "adaptation": "robbins_monro_scale_and_windowed_covariance_during_warmup_only",
            "parameterization": "logit_of_working_scale_bounds",
            "diagnostics": "rank_normalized_split_rhat_and_ess",
        },
        "status": if converged { "diagnostics_passed" } else { "diagnostics_failed" },
        "seed": posterior.seed,
        "random_stream": RANDOM_STREAM,
        "chains": posterior.chains,
        "warmup": posterior.warmup,
        "samples": posterior.samples,
        "thin": posterior.thin,
        "initialization": match posterior.initialization { Initialization::Prior => "prior", Initialization::Initial => "initial" },
        "priors": posterior.distributions.iter().map(Distribution::describe).collect::<Vec<_>>(),
        "residual_error": posterior.errors.iter().map(|e| {
            let mut v = e.spec.initial().to_value();
            v["output"] = json!(e.output);
            v["fitted"] = json!(e.spec.fitted_keys());
            // A fitted SD's bounds define its log-uniform prior.
            v["fitted_priors"] = json!(e
                .spec
                .fitted_keys()
                .iter()
                .map(|key| {
                    let (lower, upper) = e.spec.sd(key).bounds();
                    json!({"sd": key, "kind": "log_uniform", "lower": lower, "upper": upper})
                })
                .collect::<Vec<_>>());
            v
        }).collect::<Vec<_>>(),
        "summary": summaries,
        "diagnostics": {
            "max_rhat": number_or_null(max_rhat),
            "min_ess_bulk": number_or_null(min_bulk),
            "min_ess_tail": number_or_null(min_tail),
        },
        "maximum_a_posteriori_draw": {
            "chain": best_chain,
            "draw": best_draw,
            "log_posterior": density(best_chain, best_draw),
            "parameters": scalar_parameters(&model_specs, &best[..n_parameters]),
            "values": best,
        },
        "coordinates": posterior.coordinates.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
        "chain_records": chains,
        "posterior_predictive": predictive,
        "parameter_draws": parameter_draws,
        "simulations": budget.used(),
        "warnings": warnings,
        "interpretation": "Draws are from the posterior implied by the stated priors, bounds and residual-error model. Check R-hat and effective sample sizes before using summaries; a passing diagnostic does not prove convergence. maximum_a_posteriori_draw.log_posterior is the density of the reported natural values; chain_records log_target is the sampler's density on its logit-transformed scale, which includes the transform's Jacobian. Both omit normalizing constants.",
        "identity": identity,
    });
    // Polled after the result is assembled: a cancellation that arrived
    // during post-processing is not a success.
    after_simulating(&budget, control, || state(&completed))?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_solver_failure_fails_otherwise_passing_diagnostics() {
        assert!(diagnostics_pass(1.0, 1000.0, 1000.0, 400.0, 0));
        assert!(!diagnostics_pass(1.0, 1000.0, 1000.0, 400.0, 1));
        assert!(!diagnostics_pass(f64::NAN, 1000.0, 1000.0, 400.0, 0));
    }

    #[test]
    fn sampler_recovers_a_correlated_gaussian() {
        // Target N(mu, S) with S = [[1, 0.9], [0.9, 1]] * diag(1, 4) scaling.
        let mu = [1.0, -2.0];
        let s = [[1.0, 1.8], [1.8, 4.0]];
        let det = s[0][0] * s[1][1] - s[0][1] * s[1][0];
        let inv = [
            [s[1][1] / det, -s[0][1] / det],
            [-s[1][0] / det, s[0][0] / det],
        ];
        let mut target = |z: &[f64]| -> Result<Option<(f64, Vec<f64>)>> {
            let r = [z[0] - mu[0], z[1] - mu[1]];
            let q = r[0] * (inv[0][0] * r[0] + inv[0][1] * r[1])
                + r[1] * (inv[1][0] * r[0] + inv[1][1] * r[1]);
            Ok(Some((-0.5 * q, Vec::new())))
        };
        let settings = Settings {
            warmup: 2000,
            samples: 10000,
            thin: 1,
        };
        let mut chains = Vec::new();
        for c in 0..4 {
            let mut stream = Stream::new(100 + c);
            let start = vec![5.0, 5.0];
            let value = target(&start).unwrap().unwrap();
            chains
                .push(run_chain(start, value, &mut target, &mut stream, settings, false).unwrap());
        }
        let pooled: Vec<&Vec<f64>> = chains.iter().flat_map(|c| c.draws.iter()).collect();
        let n = pooled.len() as f64;
        let m: Vec<f64> = (0..2)
            .map(|j| pooled.iter().map(|p| p[j]).sum::<f64>() / n)
            .collect();
        let cov = |a: usize, b: usize| {
            pooled
                .iter()
                .map(|p| (p[a] - m[a]) * (p[b] - m[b]))
                .sum::<f64>()
                / n
        };
        assert!(
            (m[0] - mu[0]).abs() < 0.1 && (m[1] - mu[1]).abs() < 0.2,
            "{m:?}"
        );
        assert!(
            (cov(0, 0) - 1.0).abs() < 0.1
                && (cov(1, 1) - 4.0).abs() < 0.4
                && (cov(0, 1) - 1.8).abs() < 0.2
        );
        for j in 0..2 {
            let per_chain: Vec<Vec<f64>> = chains
                .iter()
                .map(|c| c.draws.iter().map(|d| d[j]).collect())
                .collect();
            let (r, bulk, tail) = convergence(&per_chain);
            assert!(
                r < 1.01 && bulk > 1000.0 && tail > 500.0,
                "{r} {bulk} {tail}"
            );
        }
        for chain in &chains {
            let rate = chain.accepted_sampling as f64 / settings.samples as f64;
            assert!((0.15..0.4).contains(&rate), "{rate}");
        }
    }

    #[test]
    fn ess_matches_the_ar1_closed_form_and_rhat_detects_disagreement() {
        // AR(1) with coefficient rho: ESS = N (1 - rho) / (1 + rho).
        let rho = 0.5;
        let chains: Vec<Vec<f64>> = (0..4)
            .map(|c| {
                let mut s = Stream::new(7 + c);
                let mut x = s.normal();
                (0..10_000)
                    .map(|_| {
                        x = rho * x + (1.0 - rho * rho).sqrt() * s.normal();
                        x
                    })
                    .collect()
            })
            .collect();
        let exact = 40_000.0 * (1.0 - rho) / (1.0 + rho);
        let (r, bulk, _) = convergence(&chains);
        assert!((bulk - exact).abs() / exact < 0.1, "{bulk} vs {exact}");
        assert!(r < 1.01);
        let shifted: Vec<Vec<f64>> = chains
            .iter()
            .enumerate()
            .map(|(c, x)| x.iter().map(|v| v + c as f64).collect())
            .collect();
        assert!(convergence(&shifted).0 > 1.1);
    }
}
