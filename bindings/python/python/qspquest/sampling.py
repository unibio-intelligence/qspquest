"""Global sensitivity, virtual populations and Bayesian posterior sampling."""

from ._analysis import in_declared_order, named, native


def global_sensitivity(
    model,
    run,
    parameters,
    readouts,
    *,
    base_samples=512,
    second_order=False,
    bootstrap=200,
    confidence=0.95,
    seed=1009,
    max_failure_fraction=0.0,
    max_simulations=100000,
    control=None,
    workers=1,
):
    """Sobol first, total and optional second-order indices, with PRCC.

    ``parameters`` maps names to ``{lower, upper, unit, distribution}``; the
    distribution defaults to uniform. ``readouts`` lists output values at a
    row or exposure metrics. The analysis needs ``base_samples * (d + 2)``
    simulations, or ``base_samples * (2d + 2)`` with second-order indices.
    """
    result = native(
        model,
        "global_sensitivity",
        {
            "run": run,
            "parameters": named(parameters, "parameters"),
            "readouts": list(readouts),
            "base_samples": base_samples,
            "second_order": second_order,
            "bootstrap": bootstrap,
            "confidence": confidence,
            "seed": seed,
            "max_failure_fraction": max_failure_fraction,
            "max_simulations": max_simulations,
            "workers": workers,
        },
        control,
    )
    return in_declared_order(result, list(parameters))


def virtual_population(
    model,
    run,
    parameters,
    readouts,
    *,
    constraints=None,
    count=100,
    max_candidates=None,
    calibration=None,
    seed=1009,
    max_simulations=100000,
    control=None,
    workers=1,
):
    """Plausible virtual patients, optionally calibrated to target moments.

    Candidates are drawn from the parameter distributions and kept when every
    readout lies within its constraint. ``calibration`` is
    ``{"targets": [{readout, mean, sd, scale}]}``; it adds maximum-entropy
    weights and, when calibration is attained, an unweighted resample in
    ``parameter_draws`` (otherwise the uncalibrated plausible patients; see
    ``calibration["parameter_draws"]``).
    """
    result = native(
        model,
        "virtual_population",
        {
            "run": run,
            "parameters": named(parameters, "parameters"),
            "readouts": list(readouts),
            "constraints": None if constraints is None else list(constraints),
            "count": count,
            "max_candidates": max_candidates,
            "calibration": calibration,
            "seed": seed,
            "max_simulations": max_simulations,
            "workers": workers,
        },
        control,
    )
    return in_declared_order(result, list(parameters))


def sample_posterior(
    model,
    parameters,
    error,
    *,
    run=None,
    observations=None,
    experiments=None,
    chains=4,
    warmup=1000,
    samples=1000,
    thin=1,
    initialization="prior",
    percentiles=(0.025, 0.5, 0.975),
    posterior_predictive=True,
    seed=1009,
    max_initialization_attempts=20,
    max_simulations=200000,
    control=None,
    workers=1,
):
    """Bayesian posterior draws by adaptive Metropolis with convergence checks.

    Give ``run`` and ``observations``, or ``experiments`` as a list of
    ``{label, run, observations}``. Each parameter's distribution is its
    prior on ``[lower, upper]``. ``error`` is one residual-error model, or a
    list of ``{output, ...}`` models; fitted SDs get log-uniform priors on
    their bounds. Check ``status`` and ``diagnostics`` before using summaries;
    one chain never passes, and ``parameter_draws`` is empty unless the
    diagnostics pass.
    """
    result = native(
        model,
        "sample_posterior",
        {
            "run": run,
            "observations": observations,
            "experiments": None if experiments is None else list(experiments),
            "parameters": named(parameters, "parameters"),
            "error": error,
            "chains": chains,
            "warmup": warmup,
            "samples": samples,
            "thin": thin,
            "initialization": initialization,
            "percentiles": list(percentiles),
            "posterior_predictive": posterior_predictive,
            "seed": seed,
            "max_initialization_attempts": max_initialization_attempts,
            "max_simulations": max_simulations,
            "workers": workers,
        },
        control,
    )
    return in_declared_order(result, list(parameters))
