.request_text <- function(value, argument) {
  if (!is.character(value) || length(value) != 1L || is.na(value) || !nzchar(value))
    stop(argument, " must be a nonempty string", call. = FALSE)
  unname(value)
}

.request_quantity <- function(value, unit, argument) {
  if (!is.numeric(value) || is.complex(value) || length(value) != 1L || !is.finite(value))
    stop(argument, " must be a finite number", call. = FALSE)
  list(value = as.double(value), unit = unit)
}

run_request <- function(end, time_unit, samples = numeric(), administrations = list(),
                        observations = NULL, parameters = NULL, solver = "diffsol_bdf",
                        budgets = list(solver_callbacks = 1000000L, events = 10000L,
                                       output_values = 1000000L),
                        rtol = 1e-8, atol = 1e-10) {
  time_unit <- .request_text(time_unit, "time_unit")
  if (!is.numeric(samples) || is.complex(samples) || !is.null(dim(samples)) ||
      any(!is.finite(samples)))
    stop("samples must be a numeric vector of finite times", call. = FALSE)
  if (!is.list(administrations) || (!is.null(observations) && !is.list(observations)))
    stop("administrations and observations must be lists of records", call. = FALSE)
  request <- list(schema = "qspquest.run/v0.1", solver = solver, budgets = budgets,
                  regimen = list(end = .request_quantity(end, time_unit, "end"),
                                 samples = lapply(unname(samples), function(time)
                                   list(value = time, unit = time_unit)),
                                 administrations = unname(administrations),
                                 observations = unname(observations), rtol = rtol, atol = atol))
  if (length(parameters)) request$parameters <- parameters
  request
}

bolus_dose <- function(target, time, amount, time_unit, amount_unit, bioavailability = 1) {
  list(target = .request_text(target, "target"),
       time = .request_quantity(time, .request_text(time_unit, "time_unit"), "time"),
       amount = .request_quantity(amount, .request_text(amount_unit, "amount_unit"), "amount"),
       delivery = list(kind = "bolus"), bioavailability = bioavailability)
}

individual_fit_request <- function(bounds, derivative_absolute_tolerances, run = NULL,
                                   observations = list(), priors = list(),
                                   max_evaluations = 1000L, max_iterations = 200L,
                                   gradient_tolerance = 1e-5) {
  if (!is.list(bounds) || !length(bounds))
    stop("bounds must be a nonempty list of parameter bound records", call. = FALSE)
  parameters <- lapply(bounds, function(bound) {
    if (!is.list(bound)) stop("each bound must be a parameter bound record", call. = FALSE)
    .request_text(bound[["parameter"]], "bound parameter")
  })
  if (anyDuplicated(parameters))
    stop("bounds must contain each fitted parameter once", call. = FALSE)
  if (!is.list(derivative_absolute_tolerances) || !length(derivative_absolute_tolerances))
    stop("derivative_absolute_tolerances must be a nonempty list with tolerances for each fitted parameter",
         call. = FALSE)
  if (!is.list(observations) || !is.list(priors))
    stop("observations and priors must be lists of records", call. = FALSE)
  if (is.null(run) && length(observations))
    stop("supply run with observations, or leave both empty for a data template", call. = FALSE)
  list(schema = "qspquest.fit/v0.1", problem = list(kind = "individual", request = list(
    objective = list(
      simulation = list(schema = "qspquest.sensitivity/v0.1", run = run,
                        with_respect_to = unname(parameters),
                        derivative_absolute_tolerances = derivative_absolute_tolerances),
      observations = unname(observations), priors = unname(priors)),
    bounds = unname(bounds), max_evaluations = max_evaluations,
    max_iterations = max_iterations, gradient_tolerance = gradient_tolerance)))
}
