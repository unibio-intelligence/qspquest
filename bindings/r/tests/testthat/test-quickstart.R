test_that("the installed quickstart runs", {
  quickstart <- system.file("doc", "quickstart.R", package = "qspquest")
  skip_if_not(nzchar(quickstart), "the quickstart is not installed")
  expect_no_error(source(quickstart, local = new.env()))
})

# The same synthetic data as the CSV vignette, built here so the test also runs
# from a checkout installation, which does not install the vignette script.
test_that("fit replay reports residuals in the prediction unit", {
  q <- function(value, unit) list(value = value, unit = unit)
  model <- compile_model(paste(
    "model one_compartment", "time_unit = h", "parameters", "  cl = 0.3 [L/h] log",
    "  v = 3 [L] log", "states", "  central = 0 [mg]", "dynamics",
    "  d/dt(central) = -cl / v * central", "outputs", "  cp = central / v [mg/L]",
    "dosing", "  central [mg] = 1", "end", sep = "\n"))
  records <- data.frame(ID = "001", TIME = c(0, 0, 1, 2, 4, 8, 12),
                        EVID = c(1, 0, 0, 0, 0, 0, 0), CMT = c(1, 2, 2, 2, 2, 2, 2),
                        AMT = c(6, 0, 0, 0, 0, 0, 0), MDV = c(1, 0, 0, 0, 0, 0, 0),
                        DV = c(NA, 2000, 1660, 1310, 910, 390, 190), WT = 70)
  template <- individual_fit_request(
    bounds = list(list(parameter = "cl", lower = q(0.05, "L/h"), upper = q(1.2, "L/h"))),
    derivative_absolute_tolerances = list(cl = list(central = q(1e-9, "mg.h/L"))))
  endpoints <- list(`2` = list(output = "cp", value_unit = "ug/L",
                               error = list(additive_sd = q(0.05, "mg/L"), proportional_sd = 0)))
  dataset <- nonmem_requests(records, run_request(12, "h"), c(`1` = "central"), "h", "mg")
  fitted <- fit_individual_data(model, individual_fit_data_requests(dataset, template, endpoints))
  predictions <- fit_observation_data_frame(model, fitted)
  expect_identical(fitted$source, records)
  expect_equal(predictions$SOURCE_ROW, 2:7)
  expect_true(all(predictions$DV_UNIT == "ug/L" & predictions$PRED_UNIT == "mg/L"))
  expect_equal(predictions$RESID, predictions$DV * 0.001 - predictions$PRED,
               tolerance = 1e-12)
  expect_true(all(abs(predictions$RESID) < 0.05))
})

test_that("population and individual predictions use their respective units", {
  row <- list(subject_index = 0L, observation_index = 0L, row = 0L,
              value = list(value = 1500, unit = "ug/L"),
              pred = list(value = 1, unit = "mg/L"),
              ipred = list(value = 1.25, unit = "mg/L"),
              time = list(value = 1, unit = "h"), side = "post", output = "cp")
  fitted <- structure(list(
    result = list(population = list(fitted_observations = list(row))),
    mapping = data.frame(SUBJECT_INDEX = 0L, OBSERVATION_INDEX = 0L,
                         RESULT_ROW = 0L, SOURCE_ROW = 2L, ID = "A")),
    class = "qspquest_population_fit_result")
  frame <- population_fit_observation_data_frame(fitted)
  expect_equal(frame$DV, 1500)
  expect_equal(c(frame$RESID, frame$IRES), c(0.5, 0.25), tolerance = 1e-12)
  fitted$result$population$fitted_observations[[1]]$value$unit <- "h"
  frame <- population_fit_observation_data_frame(fitted)
  expect_true(all(is.na(c(frame$RESID, frame$IRES))))
})
