# Global sensitivity, virtual populations and posterior sampling

This tutorial runs three uncertainty analyses on a synthetic one-compartment
model with first-order oral absorption:

1. **Global sensitivity analysis** asks which parameters drive the variance of
   an exposure readout when every parameter is uncertain at once.
2. **Virtual population generation** draws parameter sets and keeps those
   whose simulated readouts fall within plausible ranges, then optionally
   reweights them to match a target mean and SD.
3. **Bayesian parameter estimation** samples the posterior distribution of the
   parameters given concentration data and prior ranges.

The model and data are synthetic, not patient data. The example requires the
complete QSPQuest source, a Git checkout or the
[GitHub source archive](https://github.com/unibio-intelligence/qspquest/archive/refs/tags/v0.3.0.tar.gz)
of the release (the Python source distribution omits the documentation and
examples), and CPython 3.10+. For the source installation below,
Rust 1.89 or newer, Cargo and a native compiler must be on `PATH`.

The [complete runnable example](../examples/uncertainty_analysis.py) reads the
included [synthetic absorption model](../../examples/synthetic/absorption.qsp):
a 320 mg oral dose with clearance `cl` = 0.8 L/h, central volume `vc` = 6 L and
absorption rate `ka` = 1.2 1/h, sampled at eight times over 24 h. The output
`cp` is the central concentration in mg/L.

## Install and run

Run the following from the root of the extracted project, in a new virtual
environment:

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install .
python docs/examples/uncertainty_analysis.py --workers 1 --output uncertainty-1.json
python docs/examples/uncertainty_analysis.py --workers 2 --output uncertainty-2.json
```

Each run takes a few seconds and prints:

```json
{
  "auc_total_order": {"cl": 0.86, "vc": 0.17, "ka": 0.0},
  "early_first_order": {"cl": 0.0, "vc": 0.58, "ka": 0.37},
  "virtual_population": {
    "status": "complete",
    "patients": 200,
    "acceptance_rate": 0.505,
    "calibration": "attained",
    "calibrated_cmax": {"weighted_mean": 30.0, "weighted_sd": 4.0}
  },
  "regimen_comparison": {
    "variability": "parameter_draws_only",
    "subjects": 200,
    "auc_ratio_range": [2.0, 2.0]
  },
  "posterior": {
    "status": "diagnostics_passed",
    "medians": {"cl": 0.8, "vc": 6.001, "ka": 1.199},
    "max_rhat": 1.004
  }
}
```

The two saved files are identical apart from the build identity: every
sample, candidate and chain draws from its own random substream, so the
worker count does not change results. The script does not overwrite an
existing output file; delete it or choose another name before rerunning. All
computation is local; only `pip install` downloads files.

## Describe parameter uncertainty

The snippets below run from the project root after the installation above.
They reuse the example script's `run()` request and synthetic observations:

```python
import sys
sys.path.insert(0, "docs/examples")
import qspquest as qq
from uncertainty_analysis import ROOT, run, synthetic_observations

model = qq.CompiledModel((ROOT / "examples/synthetic/absorption.qsp").read_text())
observations = synthetic_observations()
```

All three analyses take parameter specifications with bounds, a unit and a
`distribution`:

```python
log = {"kind": "log_uniform"}
ranges = {
    "cl": {"lower": 0.4, "upper": 1.6, "unit": "L/h", "distribution": log},
    "vc": {"lower": 3.0, "upper": 12.0, "unit": "L", "distribution": log},
    "ka": {"lower": 0.6, "upper": 2.4, "unit": "1/h", "distribution": log},
}
```

Each parameter here is uncertain over a fourfold range centered
geometrically on its nominal value. Other kinds are `uniform`, `normal` (with
`mean` and `sd`) and `lognormal` (with `median` and `sd_log`); all are
truncated to the bounds. In `sample_posterior` the distribution is the prior.

Readouts reduce each simulation to one number: either the value at a result
row (`{"output": "cp", "row": 0}`) or an exposure metric
(`{"output": "cp", "metric": "auc"}`; also `cmax`, `cmin`, `tmax`, `endpoint`
and `time_above_threshold` with a `threshold`). Metrics use the sampled grid
without extrapolation, as in `exposure_summary`.

## Global sensitivity

```python
result = model.global_sensitivity(
    run(), ranges,
    [{"output": "cp", "metric": "auc"}, {"output": "cp", "row": 0, "name": "early"}],
    base_samples=512, bootstrap=200, seed=4)
```

The first-order index of a parameter is the fraction of readout variance it
explains alone; the total-order index adds its interactions with other
parameters. With three parameters, 512 base samples cost 512 × 5 = 2560
simulations.

AUC over the sampled times (0.25–24 h; `exposure_summary` integrates between
returned samples) is close to dose / CL, so clearance has a total-order index
of 0.86. Volume matters a little (0.17) because elimination is not complete by
24 h, and absorption hardly at all. At 15 minutes the concentration is about
dose × ka × t / vc, so volume (0.58) and absorption (0.37) explain the early
concentration and clearance explains none. Each entry in `result["readouts"]`
also has a bootstrap `interval` and partial rank correlation coefficients
(`prcc`). With 512 base samples several intervals are wider than 0.1, and
the result warns about each one; increase `base_samples` when the ranking
of two parameters depends on their difference.

## Virtual population

```python
population = model.virtual_population(
    run(), ranges, [{"output": "cp", "metric": "cmax"}],
    constraints=[{"readout": "cp.cmax", "lower": 20.0, "upper": 40.0}],
    count=200, seed=8,
    calibration={"targets": [{"readout": "cp.cmax", "mean": 30.0, "sd": 4.0}]})
```

Candidates are drawn from the parameter distributions and kept only when
Cmax lies within 20–40 mg/L. About half of the candidates pass
(`acceptance_rate`); `rejected` counts the failures of each constraint (a
candidate that fails two constraints counts in both) and
`simulation_failures` the candidates whose simulation failed. The
search stops after `max_candidates` (default 20 × `count`); with too few
plausible patients the status is `candidate_limit` and a warning suggests
what to change.

Without `calibration`, the plausible patients follow the prior restricted to
the constraints. With it, the plausible patients are reweighted so that the
mean and SD of Cmax match the targets as closely as possible while staying as
close to the unweighted population as possible (maximum entropy), and `count`
patients are selected in proportion to their weights. The `calibration`
record reports the weighted and unweighted moments and the effective sample
size of the weights. Check `calibration.status` before treating the result as
calibrated: when it is not `attained`, the weights are diagnostic only and
`parameter_draws` is the uncalibrated plausible population
(`calibration.parameter_draws` is `uncalibrated`). With status
`candidate_limit` there are fewer than `count` patients.

Each patient in `virtual_patients` has an `id`, parameter values and readouts.
`population["parameter_draws"]` can be passed as `parameter_draws` to
`compare_regimens` to simulate the virtual population under several
regimens. Pass `None` as `omega` to give each virtual subject one patient's
parameters with no extra variability:

```python
typical = {"cl": qq.quantity(0.8, "L/h"), "vc": qq.quantity(6.0, "L"),
           "ka": qq.quantity(1.2, "1/h")}
comparison = model.compare_regimens(
    {"320 mg": run(), "640 mg": run(640.0)}, typical, None, "cp",
    parameter_draws=population["parameter_draws"], subjects=200, seed=3)
```

The typical values only name the parameters and their units; every subject's
values come from its draw. Each subject picks one draw at random, so a patient
can appear more than once and `subjects` need not equal `count`. The model is
linear, so every subject's AUC exactly doubles with the dose
(`auc_ratio_range` in the printed output) and `variability` is
`parameter_draws_only`. Posterior `parameter_draws` from
`sample_posterior` work the same way; they are empty unless the posterior
diagnostics pass. Draws hold model parameters only, and
`compare_regimens` refuses zero or negative values, so draws from a
distribution that allows them cannot be passed on.

## Posterior sampling

```python
posterior = model.sample_posterior(
    ranges, {"model": "lognormal", "proportional": 0.05},
    run=run(), observations=observations,
    chains=4, warmup=4000, samples=6000, seed=12)
```

The observations are the noise-free concentrations of the nominal parameters
at the eight sampling times; the error model assumes 5% lognormal error. Four
chains of adaptive random-walk Metropolis start from prior draws, adapt their
proposal during 4000 warmup iterations and then record 6000 draws each. The
run uses 4 × (1 + 4000 + 6000) = 40,004 simulations.

`status` is `diagnostics_passed` when the rank-normalized split R̂ of every
parameter is at most 1.01 and its bulk and tail effective sample sizes are at
least 100 per chain. Here the largest R̂ is 1.004 and the posterior medians
recover the generating values. `summary` gives each parameter's mean, SD,
percentiles, R̂, effective sample sizes and Monte Carlo standard error;
`posterior_predictive` gives percentiles of the model prediction at each
observation row. They exclude the residual error, so intervals for new
measurements would be wider.

## Common mistakes

- **Reading a failed posterior.** If `status` is `diagnostics_failed`, the
  chains have not converged and the percentiles are unreliable, and
  `parameter_draws` is empty (`chain_records` keep the draws for diagnosis).
  Increase `warmup` and `samples`, run at least two chains, and rerun; do not
  loosen the diagnostic thresholds.
- **Too few base samples.** Small `base_samples` give wide intervals and can
  give slightly negative first-order indices. Read an index whose interval
  includes zero as zero.
- **Narrow constraints.** A virtual population with a low acceptance rate
  spends most of its budget on rejected candidates. Check `rejected` to find
  the constraint responsible.
- **Unreachable calibration targets.** Weights can only shift the population
  within the range of its plausible patients. If the calibration status is
  `not_attained`, or the effective sample size warning appears, widen the
  parameter distributions.
- **Budget.** Requests whose simulation count exceeds `max_simulations` are
  refused before simulating; raise the limit or reduce the request.

## Limitations

- Sensitivity indices assume independent parameters and use pseudo-random,
  not quasi-random, sampling.
- Virtual-population calibration matches means and SDs of up to eight
  readouts, not whole distributions or correlations between readouts.
- Random-walk Metropolis mixes slowly with many parameters or strongly
  correlated posteriors. There are no hierarchical (population) priors; use
  `fit_population` for population estimation.
- The analyses quantify uncertainty under the model as written; they do not
  validate the model structure.

See [analysis workflows](../ANALYSIS.md) for every argument, the result
records, checkpoint resume and references.
