# Current native schema tags are required at every document boundary.
bad_tags <- function(tag) {
  list(sub("qspquest", "other", tag, fixed = TRUE), sub("v0.1", "v99", tag, fixed = TRUE),
       NULL, c(tag, "other"), list(tag), 1, NA_character_)
}
records <- data.frame(ID = "A", TIME = 1, EVID = 0, CMT = 2, DV = 1)
run <- list(schema = "qspquest.run/v0.1", regimen = list())
prepare <- function(template) nonmem_requests(records, template, c(`1` = "central"), "h", "mg")
endpoint <- list(`2` = list(output = "cp", value_unit = "mg/L",
  error = list(additive_sd = list(value = .05, unit = "mg/L"), proportional_sd = 0)))

test_that("NONMEM-style records require a current run schema", {
  original <- run
  prepared <- prepare(run)
  expect_identical(run, original)
  expect_identical(prepared$subjects[[1]]$request$schema, run$schema)
  for (tag in bad_tags(run$schema)) {
    invalid <- run
    invalid$schema <- tag
    expect_error(prepare(invalid))
  }
})

test_that("NONMEM metadata stays in the source without changing requests", {
  decorated <- transform(records, WT = 70, CENS = 0)
  adapt <- function(data) nonmem_requests(data, run, c(`1` = "central"), "h", "mg")
  expect_identical(adapt(decorated)$source, decorated)
  expect_identical(adapt(decorated)$subjects, prepare(run)$subjects)
  expect_error(adapt(transform(decorated, CENS = 1)), "censored observations")

  metadata_only <- data.frame(ID = "A", TIME = 1, EVID = 0, DV_NOTE = "manual entry")
  expect_identical(adapt(metadata_only)$source, metadata_only)
  expect_error(adapt(data.frame(ID = "A", TIME = c(0, 1), EVID = c(1, 0),
                              AMT = c(6, 0), CMT_LABEL = c(1, 2))),
               "dose CMT")
})

test_that("NONMEM lookalike and unimplemented columns are rejected", {
  adapt <- function(data) nonmem_requests(data, run, c(`1` = "central"), "h", "mg")
  doses <- data.frame(ID = "A", TIME = c(0, 1), EVID = c(1, 0), CMT = 1,
                      AMT = c(6, 0), DV = c(NA, 1), MDV = c(1, 0))
  for (column in c("rate", "Addl", "ii", "ss", "mdv", "dv"))
    expect_error(adapt(`[[<-`(doses, column, value = 0)), "uppercase NONMEM names")
  for (column in c("DUR", "tinf", "DVID", "YTYPE", "LIMIT", "LLOQ"))
    expect_error(adapt(`[[<-`(doses, column, value = 0)), "unsupported record columns")
  for (column in c("BLOQ", "bql")) {
    expect_identical(adapt(`[[<-`(doses, column, value = 0))$subjects, adapt(doses)$subjects)
    expect_error(adapt(`[[<-`(doses, column, value = c(0, 1))), "censored observations")
  }
  # Flags on excluded rows do not reject the dataset.
  expect_no_error(adapt(transform(doses, BLQ = c(1, 0))))
})

test_that("individual fit data require current fit and sensitivity schemas", {
  prepared <- prepare(run)
  fit <- list(schema = "qspquest.fit/v0.1", problem = list(kind = "individual", request = list(
    objective = list(simulation = list(schema = "qspquest.sensitivity/v0.1", run = list()),
                     observations = list()))))
  original <- fit
  individual_fit_data_requests(prepared, fit, endpoint)
  expect_identical(fit, original)
  for (level in c("fit", "sensitivity")) {
    for (tag in bad_tags(paste0("qspquest.", level, "/v0.1"))) {
      invalid <- fit
      if (level == "fit") invalid$schema <- tag
      else invalid$problem$request$objective$simulation$schema <- tag
      expect_error(individual_fit_data_requests(prepared, invalid, endpoint))
    }
  }
})

test_that("population fit data require current schemas at every level", {
  population <- list(schema = "qspquest.fit/v0.1", problem = list(kind = "focei", request = list(
    subjects = list(list(simulation = list(schema = "qspquest.sensitivity/v0.1", run = run),
                         observations = list(), priors = list())))))
  pop_prepare <- function(template) {
    population_fit_data_requests(records, template, c(`1` = "central"), endpoint, "h", "mg")
  }
  original <- population
  pop_prepare(population)
  expect_identical(population, original)
  for (level in c("fit", "sensitivity", "run")) {
    for (tag in bad_tags(paste0("qspquest.", level, "/v0.1"))) {
      invalid <- population
      if (level == "fit") invalid$schema <- tag
      if (level == "sensitivity") invalid$problem$request$subjects[[1]]$simulation$schema <- tag
      if (level == "run") invalid$problem$request$subjects[[1]]$simulation$run$schema <- tag
      expect_error(pop_prepare(invalid))
    }
  }
})

test_that("result data frames require a current result schema", {
  result <- list(schema = "qspquest.result/v0.1", times = list(0), sides = list("post"),
    time_unit = "h", outputs = list(list(name = "cp", unit = "mg/L", values = list(1))),
    identity = list(compiler = "test-build"))
  frame <- result_data_frame(result)
  expect_equal(frame$VALUE, 1)
  expect_identical(attr(frame, "execution_identity"), result$identity)
  for (tag in bad_tags(result$schema)) {
    invalid <- result
    invalid$schema <- tag
    expect_error(result_data_frame(invalid))
  }
  empty <- result
  empty$outputs <- list()
  empty_frame <- result_data_frame(empty)
  expect_s3_class(empty_frame, "data.frame")
  expect_equal(nrow(empty_frame), 0L)
  expect_identical(names(empty_frame), c("TIME", "SIDE", "OUTPUT", "VALUE", "UNIT"))
})

test_that("request constructors encode singleton arrays and preserve overrides", {
  dose <- bolus_dose("central", time = 30, amount = 6, time_unit = "min",
                     amount_unit = "mg", bioavailability = 0.8)
  budgets <- list(solver_callbacks = 100L, events = 10L, output_values = 20L)
  request <- run_request(2, "h", samples = c(t1 = 1), administrations = list(dose1 = dose),
                         solver = "diffsol_tsit45", budgets = budgets)
  encoded <- jsonlite::fromJSON(qspquest:::.encode(request), simplifyVector = FALSE)
  expect_identical(encoded$regimen$samples, list(list(value = 1L, unit = "h")))
  expect_equal(encoded$regimen$administrations, list(dose))
  expect_identical(encoded$solver, "diffsol_tsit45")
  expect_identical(encoded$budgets, budgets)
  expect_error(run_request(2, NA_character_), "time_unit must be a nonempty string")
  expect_error(bolus_dose("central", 0, 1i, "h", "mg"), "amount must be a finite number")

  bound <- list(parameter = "cl", lower = list(value = 0.1, unit = "L/h"),
                upper = list(value = 2, unit = "L/h"))
  tolerance <- list(cl = list(central = list(value = 1e-9, unit = "mg.h/L")))
  fit <- individual_fit_request(list(cl = bound), tolerance, max_iterations = 10L)
  encoded <- jsonlite::fromJSON(qspquest:::.encode(fit), simplifyVector = FALSE)
  config <- encoded$problem$request
  expect_identical(config$objective$simulation$with_respect_to, list("cl"))
  expect_identical(config$objective$simulation$derivative_absolute_tolerances, tolerance)
  expect_identical(config$max_iterations, 10L)
  expect_error(individual_fit_request(list(bound, bound), tolerance), "each fitted parameter once")
  expect_error(individual_fit_request(list(bound), list()),
               "derivative_absolute_tolerances must be a nonempty list")
})
