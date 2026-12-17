test_that("sensitivity, virtual populations and posterior sampling follow closed forms", {
  source_text <- paste("model synthetic_decay", "time_unit = h", "parameters", "  k = 0.1 [1/h] log",
    "  s = 1 [1] log", "states", "  amount = 6 [mg]", "dynamics", "  d/dt(amount) = -k * amount",
    "outputs", "  remaining = s * amount [mg]", "end", sep = "\n")
  model <- compile_model(source_text)
  q <- function(value, unit) list(value = value, unit = unit)
  times <- c(1, 2, 4, 8)
  run <- list(schema = "qspquest.run/v0.1", solver = "diffsol_bdf",
    budgets = list(solver_callbacks = 100000L, events = 100L, output_values = 1000L),
    regimen = list(end = q(8, "h"), samples = list(),
      observations = lapply(times, function(t) list(time = q(t, "h"), side = "post")),
      administrations = list(), rtol = 1e-9, atol = 1e-11))
  ranges <- list(k = list(lower = 0.05, upper = 0.2, unit = "1/h"),
                 s = list(lower = 0.8, upper = 1.2, unit = "1"))
  # remaining(1 h) = 6 s exp(-k). With these ranges Var(s) = 0.4^2 / 12 dominates:
  # S_s = E[exp(-k)]^2 Var(s) / Var(y), about 0.88, and S_k about 0.12.
  gsa <- global_sensitivity(model, run, ranges, list(list(output = "remaining", row = 0L)),
                            base_samples = 128L, bootstrap = 0L, seed = 2L)
  expect_identical(gsa$parameters[[1]]$name, "k")
  first <- vapply(gsa$readouts[[1]]$first_order, function(e) e$estimate, numeric(1))
  expect_true(all(abs(first[2] - 0.88) < 0.08, abs(first[1] - 0.12) < 0.08))
  vp <- virtual_population(model, run, ranges, list(list(output = "remaining", row = 3L)),
                           constraints = list(list(readout = "remaining[3]", upper = 3)),
                           count = 20L, seed = 4L)
  expect_identical(vp$status, "complete")
  expect_true(all(vapply(vp$virtual_patients, function(p) p$readouts[["remaining[3]"]] <= 3, logical(1))))
  # Without omega each compared subject is one plausible patient.
  compared <- compare_regimens(model, list(base = run), list(k = q(0.1, "1/h"), s = q(1, "1")),
                               output = "remaining", parameter_draws = vp$parameter_draws,
                               subjects = 5L, seed = 6L)
  expect_identical(compared$variability, "parameter_draws_only")
  endpoints <- vapply(compared$regimens$base$subject_metrics, function(m) m$endpoint, numeric(1))
  expect_true(all(endpoints <= 3))
  obs <- lapply(seq_along(times) - 1L, function(row)
    list(row = row, output = "remaining", value = q(6 * exp(-0.1 * times[row + 1L]), "mg")))
  post <- sample_posterior(model, ranges["k"], list(model = "lognormal", proportional = 0.05),
                           run = run, observations = obs, chains = 2L, warmup = 300L,
                           samples = 300L, seed = 5L, posterior_predictive = FALSE)
  k <- post$summary[[1]]
  expect_identical(k$name, "k")
  expect_true(abs(k$values[[2]] - 0.1) < 0.02)
})
