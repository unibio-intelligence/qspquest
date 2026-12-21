# Changelog

## 0.4.0

- The solver backend is upstream Diffsol 0.20.3 (previously 0.18.0) at a
  pinned Git revision. Results record `backend_version` as
  `0.20.3+git:<revision>`, so engine identities and result records differ from
  0.3.0. Adjoint tolerances and callback-derived solver limits are unchanged.
- A scheduled reset can declare `"operation": "multiply"` to scale its target
  by a nonnegative factor written with unit `1` (x = v·x) instead of setting
  it (x = v, the default). Forward sensitivities of the target are scaled by
  the same factor. Requests without `operation` behave, serialize and hash as
  before. Root-event resets refuse `multiply`. Rust callers that construct
  `Event::Reset`, `StateReset` or `RootAction::Reset` add
  `operation: ResetOperation::Set` to keep their behavior, and custom
  `Model::apply_reset` implementations take the new `operation` argument.
  Event frames identify multiply resets as `reset_multiply`.
- The runtime, notebook, R and all-in-one images now use Debian Trixie. The
  standalone MCP image contains only its executable, required native libraries,
  runtime data and notices. Use its MCP endpoint or `docker logs` to inspect it.
  It contains no shell or package manager.
- Updated the MCP transport and archive libraries and patched the Wasmtime,
  Rustls and WebPKI dependencies. The release locks `rmcp` 3.16.0, `zip` 9.8.2,
  `wasmtime` 48.0.12, `rustls` 0.23.49 and `rustls-webpki` 0.103.16. It also
  updates URL parsing, the bundled root certificates and the Tokio runtime.
- R package 0.2.2 preserves the offline HTML tutorial and runnable examples in
  CRAN archives and builds with Rust 1.99 while keeping the Rust 1.89 minimum.
- R package 0.2.1: `global_sensitivity`, `virtual_population` and
  `sample_posterior` accept named lists of readouts, constraints, calibration
  targets, observations and experiments (names become readout names or
  experiment labels) and refuse missing scalar controls instead of silently
  using defaults. The help page states that readout and observation `row`
  values are zero-based, that posterior predictive percentiles exclude
  residual error, and how calibration status and draws relate. The vignette
  plot no longer writes `Rplots.pdf` when run non-interactively.

## 0.3.0

- `global_sensitivity` computes variance-based (Sobol) first-order,
  total-order and optional second-order sensitivity indices of scalar
  readouts, with bootstrap intervals and partial rank correlation
  coefficients (`qspquest.global-sensitivity/v0.1`).
- `virtual_population` generates plausible virtual patients by sampling
  parameter distributions and keeping those whose readouts satisfy declared
  ranges, with optional maximum-entropy calibration to target readout means
  and SDs (`qspquest.virtual-population/v0.1`).
- `sample_posterior` samples Bayesian posteriors with adaptive random-walk
  Metropolis and reports rank-normalized split R-hat, bulk and tail effective
  sample sizes and percentiles of the model prediction at each observation
  (without residual error) (`qspquest.posterior/v0.1`). Diagnostics fail when
  any point inside the prior bounds cannot be evaluated.
- `compare_regimens` accepts `parameter_draws` without `omega`: each virtual
  subject takes one draw and has no random effect (`variability:
  "parameter_draws_only"`), so virtual-population and posterior draws can be
  compared across regimens directly when they hold positive model parameter
  values. The MCP `population` block accepts the
  same and refuses a block with neither `omega` nor `parameter_draws`.
- The three operations are available from Python, R, `qspquest analyze`, the
  browser engine and the MCP `analyze` tool. Their results do not depend on
  the worker count, and Python runs can be cancelled and resumed from a
  checkpoint. A new tutorial covers all three.
- Run identities record `build_options_sha256`, a hash of the Cargo
  build options visible to the build script (optimization, debug assertions,
  panic strategy, target features and `CARGO_PROFILE_*` overrides), so a
  checkpoint or identity check no longer treats builds that differ only in
  those settings as the same build. Profile settings the build script cannot
  see, such as `codegen-units` set only through `cargo --config` or in the
  profile of a workspace that builds the crates from crates.io, and
  dependency versions resolved without the lock file are not recorded. The
  field is optional when reading, so earlier records remain valid; readers
  from earlier releases reject it, so upgrade them before reading new records.
- `cargo test` skips 29 long-running SAEM population fits; run them with
  `cargo test -- --include-ignored`. Release checks include them.

## 0.2.1

- The Python source distribution includes the files needed to build and install the package.
- Container builds include dependency notices that match the workspace lockfile.

## 0.2.0

- JSON models can declare one-dimensional or tensor `spatial` fields on
  planar, cylindrical, spherical, Cartesian and categorical axes, with
  diffusion, upwind or limited advection, categorical transfer and exchange
  with scalar states. Spatial models use the standard dosing and sampling
  request; smooth spatial models support forward sensitivities and fitting.
  The CLI `validate` command and Python `CompiledModel.spatial_layout` report
  the field layout; for spatial models `validate` also reports
  `compiled_states`. Planar, cylindrical and spherical axes combine only with
  categorical axes in a tensor mesh, and a radial axis starting at zero radius
  needs a `no_flux` lower boundary.
- JSON models can declare `root_events`: a one-shot reset or bolus when an
  output crosses a threshold in a declared `direction` (`rising`, `falling` or
  `either`). A scheduled dose, reset or covariate step that moves the output
  across the threshold queues the event for that boundary. The action runs
  after the scheduled changes, even if a later change at the same time
  reverses the crossing. Root events require
  `diffsol_bdf` with local error control and cannot be combined with
  `dose_history`, `dose_switches` or a bolus target with `dosing.lag`.
- `qspquest adjoint` and Python `adjoint()` return the gradient of a weighted
  sum of sampled outputs for smooth runs without doses, resets, covariate
  changes, root events, checkpoints or trajectory invariants
  (`qspquest.adjoint/v0.1` request and result schemas). Built-in `linear_pk`
  models declare nonnegativity invariants.
- Event-time sensitivities report derivative units as `(output unit)/(parameter
  unit)`, matching forward sensitivities. Numerical event derivatives are
  rejected when one-sided differences disagree (a cusp) or when the perturbation
  reorders events or moves an event across an observation.
- Forward sensitivities accept conditionals whose condition does not depend on
  the differentiated parameters or states, provided each branch is smooth.
- Models may have up to 4,096 dynamical states. Models with 64 or more states
  and a known Jacobian pattern use the sparse linear solver.
- Run plans with root events report `result_rows` and `driver_rows` as upper
  bounds, reserving two rows per declared event.
- MCP readout requests on the public HTTP profile return readouts and requested
  values with a summary-only trajectory instead of failing the response budget.
  Unknown names suggest the closest valid name, and `fit_individual` warns when
  there are fewer observations than fitted parameters without priors.
- New tutorials cover spatial diffusion, radial tissue exposure, spatial
  exchange and fitting, root events and adjoints, population bridging and
  exposure matching across regimens.

## 0.1.2

- R adds `run_request()`, `bolus_dose()`, and `individual_fit_request()` to
  build simulation and fit requests with explicit units and numerical defaults.
- The R vignette walks through a bolus simulation, a fit to synthetic CSV
  concentrations, and an observed-versus-predicted plot.
- R preserves extra NONMEM-style columns as source metadata and reports
  observation residuals in prediction units after compatible unit conversion.
  Lowercase spellings of record columns and unapplied columns such as DUR and
  DVID are rejected rather than ignored.

## 0.1.1

- QSPQuest has one SAEM engine. `saem` fit requests and the analysis
  `fit_population` and `bootstrap_population` run the same sampler and
  M-steps; the capability catalog lists one `saem` estimator.
- `saem` fit requests accept 1 to 8 effects, covariate effects on any random
  effect, `covariance: "diagonal"`, `sweeps`, and `proportional_error_fit`,
  alone or with `additive_error_fit` for a combined normal residual model.
  The marginal OFV refinement covers one effect with fixed residual error
  and up to four covariate effects, or with a fitted additive SD and no
  covariates. It also covers two effects with full Omega, no covariates and a
  fixed or fitted additive SD.
  Log-Wald uncertainty also needs fixed residual error and no covariates. Other
  fits report the complete-data surrogate. The one-effect marginal route
  admits up to 1,024 subjects, and other routes admit up to 128.
- With two or more effects the SAEM sampler adds an adaptive joint proposal,
  and proposal scales can shrink to one thousandth of the effect SD, so chains
  keep moving with precise data. Fit results change from earlier releases at
  the same seed.
- `estimated_residual_error` can report a fitted `proportional_sd`.
- The residual-error M-step of every SAEM fit solves its objective by closed
  form or projected Newton. The earlier solver could stall when one SD hardly
  affected the variance, which failed bootstrap replicates with a combined
  residual model. Analysis fits with fitted residual SDs change slightly.
- The projected-BFGS optimizer used by `fit_data` (gradient method),
  `profile_likelihood` and the analysis residual fits restarts its curvature
  estimate when a bound becomes active or inactive. It previously crept
  towards optima with an active bound and could stop at its iteration limit.
  Their results can change slightly.
- Python and R provide plotting and table helpers for simulation, fitting and
  predictive-check results, saved CSV tables, model comparisons and target attainment.
- Regimen figures accept single-percentile and two-percentile summaries, and BLQ
  predictive-check figures keep strata in separate panels.
- Single-dose and multiple-dose PK tutorials include runnable examples and figures.
- The all-in-one Docker image includes the CLI, Python, JupyterLab, R and the MCP server.
- Profile likelihood and the population residual-error fit reject a failed optimizer
  line search instead of reporting convergence.
- The capability catalog (`qspquest://capability-catalog`) no longer has the
  fields `compiler_source_sha256`, `backend_version` and `source_snapshot`.
  The capability registry and `get_capability` still report
  `compiler_source_sha256`; the value is now the engine source digest of the
  running build, the same value as in run identities.
- Entries in the documentation index (`qspquest://documentation`) no longer
  have `source_sha256` and `content_sha256`. The server embeds each resource
  when it is built.
- R uses the Python analysis names: `fit_data` is the native likelihood fit
  (formerly `fit_observations`). The data-frame fits are now
  `individual_fit_data_requests` and `fit_individual_data` (formerly
  `fit_data_requests` and `fit_data`).
- Analysis workflows (`fit_data`, `fit_population`, `fit_diagnostics`,
  `visual_predictive_check`, `profile_likelihood`, `bootstrap_population`,
  `exposure_summary`, `compare_regimens` and `event_sensitivities`) run in the
  native engine. They are available from R, from the CLI as
  `qspquest analyze` and from the browser engine as `analyze`. The Python
  `analysis` extra is removed; NumPy and SciPy are no longer required.
- Stochastic analyses use SplitMix64 substreams per replicate, bootstrap
  replicate or virtual subject. Rerunning an earlier analysis with the same
  seed gives results that differ within Monte Carlo error. Results are `v0.2`
  records, and checkpoints from earlier versions cannot be resumed.
- `fit_data(method=...)` accepts `"gradient"` (default) and
  `"derivative_free"` instead of `"L-BFGS-B"` and `"Powell"`.
- The population SAEM's residual-error step uses the analytic second moment
  of left-censored residuals instead of sampled latent values.
- Native parameter and regimen arguments are ordered arrays of named records;
  the Python and R functions convert their mappings.
- Fitted observation rows from `fit_data` and `fit_population` include
  `time_unit`, and Python returns fitted parameters in the declared order.
- MCP (breaking): `simulate`, `scan_parameters`, `fit_scalar` and
  `fit_individual` refuse a library model whose availability record does not
  list `exploratory_simulation`, with error code `operation_outside_supported`
  and its `preset_ids`. Such models previously accepted free-form doses and
  parameters and returned an ordinary result. Run a stored scenario instead,
  or `fork_model` the model and treat the copy as an unqualified research model.
- MCP (breaking): public and managed servers refuse a library in which any
  archive fails its checksum, path or other archive checks. Holding a failing
  archive and serving the rest applies to the local profile only.
- MCP: `simulate_steady_state` gives steady-state readouts for any model,
  nonlinear ones included; `summarize_profile` with `route`, and the `nca`
  readout with `route`, give single-dose NCA as
  `qspquest.noncompartmental_analysis` computes it, including BLQ rules;
  `scan_parameters` scans covariates and dose amounts; and dose amounts may be
  given per body mass (for example mg/kg).
- MCP builds with the `analysis` feature add an `analyze` tool for the native
  analyses, with a `plan_run` preparation that runs no simulation and draws no
  random numbers. `compare_regimens` is one operation in every interface: the
  MCP tool accepts a `population` block for paired virtual-subject comparisons,
  and without it reports the native deterministic comparison of its members.
  The native `compare_regimens` runs deterministically when `omega`,
  `random_effects` and `parameter_draws` are absent. Hosted analyses state
  `max_simulations` (at most 500) and run on one worker.
- MCP window readouts use the native analysis trapezoid; their values are
  unchanged.

## 0.1.0

- PK/PD simulation with BDF, ESDIRK34, TR-BDF2 and TSIT45 solvers.
- Scalar, individual and population fitting, sensitivity analysis and parameter scans.
- CLI, Python, R, browser and MCP interfaces using the same model and request formats.
- Native `.qsp` models, OMEX library loading and reproducible run identities.
- Installation guides and runnable simulation, fitting and library tutorials.

See each workflow’s documentation for supported estimators, units and limits.
