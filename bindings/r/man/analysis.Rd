\name{run_analysis}
\alias{run_analysis}
\alias{fit_data}
\alias{fit_population}
\alias{fit_diagnostics}
\alias{visual_predictive_check}
\alias{profile_likelihood}
\alias{bootstrap_population}
\alias{exposure_summary}
\alias{compare_regimens}
\alias{event_sensitivities}
\alias{global_sensitivity}
\alias{virtual_population}
\alias{sample_posterior}
\title{Native Analysis Workflows}
\description{Fit bounded parameters and residual standard deviations, fit
population models by stochastic approximation expectation-maximization (SAEM),
compute likelihood profiles, subject bootstraps, visual predictive checks,
sampled-trajectory exposure metrics, paired regimen comparisons, checked
event-time derivatives, Sobol global sensitivity indices, virtual populations
and Bayesian posterior samples. Every simulation runs in the QSPQuest engine, and R and
Python call the same native implementation.}
\usage{
run_analysis(model, operation, arguments)
fit_data(model, run, observations, parameters, error,
  max_simulations = 2000L, max_iterations = 300L, tolerance = 1e-7,
  method = c("gradient", "derivative_free"))
fit_population(model, subjects, parameters, omega, error, covariates = list(),
  covariance = c("full", "diagonal"), variance_bounds = c(1e-4, 2),
  seed = 1009L, max_iterations = 600L, burn_in = 150L, sweeps = 3L,
  tolerance = 0.01, max_simulations = 200000L)
fit_diagnostics(fit)
visual_predictive_check(model, subjects, parameters, omega, error,
  random_effects = NULL, covariates = list(), replicates = 100L, bins = NULL,
  percentiles = c(0.05, 0.5, 0.95), confidence = 0.95,
  prediction_corrected = FALSE, stratify = character(), seed = 1009L,
  max_simulations = 50000L, workers = 1L)
profile_likelihood(model, run, observations, parameters, error, parameter, grid,
  confidence = 0.95, max_simulations = 20000L, max_iterations = 300L)
bootstrap_population(model, subjects, parameters, omega, error,
  replicates = 100L, confidence = 0.95, seed = 1009L,
  minimum_success_fraction = 0.8, max_simulations = 1000000L, ...)
exposure_summary(result, output, threshold = NULL)
compare_regimens(model, regimens, parameters, omega = NULL, output,
  random_effects = NULL, subjects = 100L, seed = 1009L, threshold = NULL,
  percentiles = c(0.05, 0.5, 0.95), parameter_draws = NULL,
  max_simulations = 50000L, workers = 1L)
event_sensitivities(model, run, parameters, relative_step = 1e-3,
  relative_tolerance = 0.02, absolute_tolerance = 1e-6, max_simulations = 1000L)
global_sensitivity(model, run, parameters, readouts, base_samples = 512L,
  second_order = FALSE, bootstrap = 200L, confidence = 0.95, seed = 1009L,
  max_failure_fraction = 0, max_simulations = 100000L, workers = 1L)
virtual_population(model, run, parameters, readouts, constraints = NULL,
  count = 100L, max_candidates = NULL, calibration = NULL, seed = 1009L,
  max_simulations = 100000L, workers = 1L)
sample_posterior(model, parameters, error, run = NULL, observations = NULL,
  experiments = NULL, chains = 4L, warmup = 1000L, samples = 1000L, thin = 1L,
  initialization = c("prior", "initial"), percentiles = c(0.025, 0.5, 0.975),
  posterior_predictive = TRUE, seed = 1009L, max_initialization_attempts = 20L,
  max_simulations = 200000L, workers = 1L)
}
\arguments{
\item{model}{A compiled model returned by \code{compile_model}.}
\item{operation}{Native operation name, for example \code{"fit_data"}.}
\item{arguments}{A named list of native arguments for \code{run_analysis}.}
\item{run}{A \code{qspquest.run/v0.1} request as an R list.}
\item{observations}{A list of rows, each with \code{row}, \code{output},
\code{value} (a quantity) and optional \code{censoring = "left"}. \code{row}
is a zero-based index into the result rows of \code{simulate_model(model, run)}:
\code{row = 0L} is the first result row. Without an explicit observation grid,
result rows can include the run start and rows before and after dose events
as well as the requested samples, so check the simulated \code{times} and
\code{sides} (pre- and post-dose rows share a time). When a fit or sampled
analysis varies a dose time or lag, give an explicit
\code{regimen$observations} grid so a moving dose cannot shift the rows.}
\item{parameters}{A named list. For fitting, each item has \code{initial},
\code{lower}, \code{upper}, \code{unit} and optional \code{path}; for
simulation-based checks, each item is a quantity with \code{value} and
\code{unit}. List order defines the order of \code{omega}.}
\item{error}{Residual error: \code{model} (\code{"normal"} or
\code{"lognormal"}), \code{additive} and \code{proportional}. A fitted SD is a
list with \code{initial}, \code{lower} and \code{upper}.}
\item{subjects}{A list of subjects, each with \code{run}, \code{observations},
optional \code{id} and optional \code{covariates}. In \code{compare_regimens},
the number of virtual subjects.}
\item{omega}{Random-effect covariance matrix, in parameter order. In
\code{compare_regimens} it may be \code{NULL} when \code{parameter_draws} are
given: each virtual subject then takes one draw and has no random effect.}
\item{covariates}{Covariate effects. For fitting, each has \code{parameter},
\code{covariate}, \code{reference}, \code{initial}, \code{lower} and
\code{upper}; for predictive checks, \code{parameter}, \code{covariate},
\code{reference} and \code{estimate}.}
\item{covariance}{Full or diagonal random-effect covariance.}
\item{variance_bounds}{Lower and upper variance bounds, shared or per effect.}
\item{seed}{Integer seed. Each work unit draws from its own substream.}
\item{max_simulations}{Aggregate limit on native simulations, including failed
simulations.}
\item{max_iterations, burn_in, sweeps, tolerance}{Optimizer or SAEM controls.}
\item{method}{\code{"gradient"} (projected BFGS with central differences) or
\code{"derivative_free"} (compass pattern search).}
\item{fit}{A fit result from \code{fit_data} or \code{fit_population}.}
\item{random_effects}{Names of parameters with random effects; all by default.}
\item{replicates}{Number of simulated replicates.}
\item{bins}{Optional increasing time-bin edges.}
\item{percentiles}{Increasing percentiles in (0, 1).}
\item{confidence}{Interval confidence level in (0, 1).}
\item{prediction_corrected}{Whether to apply prediction correction.}
\item{stratify}{Up to two subject covariate names.}
\item{workers}{Native worker threads (1 to 8). Results do not depend on it.}
\item{parameter}{Name of the profiled parameter.}
\item{grid}{Increasing values of the profiled parameter.}
\item{minimum_success_fraction}{Fraction of converged replicates required for
intervals.}
\item{...}{Population fit options passed to each bootstrap fit.}
\item{result}{A simulation result returned by \code{simulate_model}.}
\item{output}{Output name.}
\item{threshold}{Optional concentration threshold.}
\item{regimens}{A named list of run requests; the first is the reference.}
\item{parameter_draws}{Optional list of parameter quantity sets, for example
from a bootstrap, to propagate parameter uncertainty.}
\item{relative_step, relative_tolerance, absolute_tolerance}{Central-difference
step and agreement tolerances.}
\item{readouts}{For \code{global_sensitivity} and \code{virtual_population}, a
list of readouts, each with \code{output}, \code{metric} (\code{"value"},
\code{"auc"}, \code{"cmax"}, \code{"cmin"}, \code{"tmax"}, \code{"endpoint"} or
\code{"time_above_threshold"}), \code{row} for values, \code{threshold} and an
optional \code{name}. As for observations, \code{row} is zero-based:
\code{row = 0L} selects the first result row. A named list uses its names as
readout names. In these functions and \code{sample_posterior} each
parameter has \code{lower}, \code{upper}, \code{unit} and an optional
\code{distribution}, always a list with \code{kind}:
\code{list(kind = "uniform")} (default), \code{list(kind = "log_uniform")},
\code{list(kind = "normal", mean = 0.1, sd = 0.02)} or
\code{list(kind = "lognormal", median = 0.1, sd_log = 0.3)}, limited to the
bounds. \code{mean}, \code{sd} and \code{median} are in the parameter's unit;
\code{sd_log} is the unitless SD of the parameter's natural logarithm. In \code{sample_posterior} the
distribution is the prior.}
\item{base_samples, second_order, bootstrap, max_failure_fraction}{Sobol
design: base samples (each costs \code{d + 2} simulations, or \code{2d + 2}
with second-order indices), bootstrap replicates for intervals and the
largest fraction of base samples allowed to fail.}
\item{constraints, count, max_candidates, calibration}{Plausibility ranges
(\code{readout}, \code{lower}, \code{upper}), the number of plausible patients
wanted, the candidate limit and optional moment targets, for example
\code{list(targets = list(list(readout = "trough", mean = 1.2, sd = 0.3,
scale = "linear")))}, with \code{mean} and \code{sd} on the chosen
\code{scale} (\code{"linear"} or \code{"log"}).}
\item{experiments}{Instead of \code{run} and \code{observations}, a list of
experiments with \code{label}, \code{run} and \code{observations} that share
the parameters. A named list uses its names as labels.}
\item{chains, warmup, samples, thin, initialization, max_initialization_attempts}{MCMC
controls: chains start from prior draws or from \code{initial} values.}
\item{posterior_predictive}{Whether to report, at every observation,
percentiles of the model prediction over the posterior draws. They exclude
residual error, so they are bands for the model prediction, not intervals for
future observations.}
}
\value{A parsed result list. Inspect \code{status} before interpreting
estimates; a returned result does not imply convergence. For
\code{virtual_population}, a \code{complete} status means enough plausible
patients were found; calibration is reported separately in
\code{calibration$status} (\code{"attained"}, \code{"not_attained"} or
\code{"not_attempted"}). \code{summary} describes the unweighted plausible
patients, and \code{parameter_draws} are the uncalibrated plausible patients
unless calibration is attained.}
\details{\code{fit_data} is the same analysis as the Python \code{fit_data};
\code{fit_individual_data} fits the native requests that
\code{individual_fit_data_requests} prepares from data frames. The SAEM objective is a complete-data surrogate,
not a marginal likelihood. Predictive-check intervals describe Monte Carlo
variation of replicate quantiles, not parameter uncertainty. Checkpoints and
progress callbacks are available from Python only. \code{sample_posterior}
uses adaptive random-walk Metropolis; check \code{status}, R-hat and effective
sample sizes before using its summaries.}
\examples{
source <- paste(
  "model synthetic_decay",
  "time_unit = h",
  "parameters",
  "  k = 0.1 [1/h] log",
  "states",
  "  amount = 6 [mg]",
  "dynamics",
  "  d/dt(amount) = -k * amount",
  "outputs",
  "  remaining = amount [mg]",
  "end", sep = "\n")
model <- compile_model(source)
quantity <- function(value, unit) list(value = value, unit = unit)
run <- list(
  schema = "qspquest.run/v0.1", solver = "diffsol_bdf",
  budgets = list(solver_callbacks = 100000L, events = 100L,
                 output_values = 1000L),
  regimen = list(end = quantity(24, "h"),
    samples = lapply(c(0, 2, 4, 8, 12, 24), quantity, unit = "h"),
    administrations = list(), rtol = 1e-9, atol = 1e-11))
summary <- exposure_summary(simulate_model(model, run), "remaining")
summary$auc
# Readout rows are zero-based. This run has no doses, so its result rows are
# the sampled times: row 0 is 0 h and row 3 is 8 h. Names of the readout list
# become readout names.
population <- virtual_population(model, run,
  list(k = list(lower = 0.05, upper = 0.2, unit = "1/h")),
  readouts = list(at_8h = list(output = "remaining", row = 3L)),
  constraints = list(list(readout = "at_8h", upper = 3)),
  count = 5L, seed = 1L)
population$status
observations <- lapply(seq_along(c(0, 2, 4, 8, 12, 24)) - 1L, function(row)
  list(row = row, output = "remaining",
       value = quantity(6 * exp(-0.1 * c(0, 2, 4, 8, 12, 24)[row + 1L]), "mg")))
fit <- fit_data(model, run, observations,
  list(k = list(initial = 0.3, lower = 0.01, upper = 1, unit = "1/h")),
  list(additive = 0.05))
stopifnot(identical(fit$status, "converged"),
          abs(fit$parameters$k$value - 0.1) < 1e-4)
}
