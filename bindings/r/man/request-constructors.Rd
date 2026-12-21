\name{run_request}
\alias{run_request}
\alias{bolus_dose}
\alias{individual_fit_request}
\title{Construct Simulation and Individual Fit Requests}
\description{Build versioned request lists for simulation and bounded
individual Gaussian fitting. The constructors supply routine numerical and
work limits. The model engine checks the requests against the compiled model
when they are used.}
\usage{
run_request(end, time_unit, samples = numeric(), administrations = list(),
            observations = NULL, parameters = NULL, solver = "diffsol_bdf",
            budgets = list(solver_callbacks = 1000000L, events = 10000L,
                           output_values = 1000000L),
            rtol = 1e-8, atol = 1e-10)

bolus_dose(target, time, amount, time_unit, amount_unit, bioavailability = 1)

individual_fit_request(bounds, derivative_absolute_tolerances, run = NULL,
                       observations = list(), priors = list(),
                       max_evaluations = 1000L, max_iterations = 200L,
                       gradient_tolerance = 1e-5)
}
\arguments{
\item{end}{End time in \code{time_unit}. The simulation starts at zero in
the model's time unit.}
\item{time_unit}{Explicit unit for the supplied numeric times, for example
\code{"h"}.}
\item{samples}{Numeric sampling times in \code{time_unit}. Leave empty when
using explicit observation points or when the CSV adapter supplies times.}
\item{administrations}{List of administration records, for example
\code{list(bolus_dose(...))}.}
\item{observations}{For a run, a list of records with \code{time} (a quantity)
and \code{side} (\code{"pre"} or \code{"post"}). Use these to choose a side
at an event. For a fit, a list of observation records with zero-based result
\code{row}, \code{output}, measured \code{value} (a quantity), and a
Gaussian \code{error} specification.}
\item{parameters}{Named list of parameter overrides as quantities.
By default the model's parameter values apply.}
\item{solver}{Solver identifier. The default is the implicit BDF solver.}
\item{budgets}{Named list of positive whole-number limits for
\code{solver_callbacks}, \code{events}, and \code{output_values}, per run.}
\item{rtol, atol}{Relative and absolute integration tolerances.
The scalar absolute tolerance is applied in each state's numeric unit.}
\item{target}{Name of a dosing target declared by the model.}
\item{time}{Bolus time in \code{time_unit}.}
\item{amount}{Bolus amount in \code{amount_unit}.}
\item{amount_unit}{Explicit unit of the bolus amount, for example \code{"mg"}.}
\item{bioavailability}{Fraction of the amount delivered, defaulting to one.}
\item{bounds}{List of records with \code{parameter}, \code{lower}, and
\code{upper}. Specify each fitted parameter once, with lower and upper
quantities. List order defines the sensitivity parameter order.}
\item{derivative_absolute_tolerances}{Named list indexed first by fitted
parameter and then by state. Supply each absolute sensitivity tolerance as
a positive quantity in state units divided by parameter units.}
\item{run}{A run request for a direct fit. Leave \code{run} and
\code{observations} empty for \code{individual_fit_data_requests}.}
\item{priors}{List of prior records. The empty list gives maximum likelihood.}
\item{max_evaluations, max_iterations}{Maximum objective evaluations and
optimizer iterations.}
\item{gradient_tolerance}{Optimizer gradient tolerance.}
}
\value{
\code{run_request} returns a list for \code{simulate_model} or an empty
schedule template for \code{nonmem_requests}. \code{bolus_dose} returns an
administration record. \code{individual_fit_request} returns a list for
\code{fit_model} or a template for \code{individual_fit_data_requests}.
}
\details{
A quantity is a list such as \code{list(value = 6, unit = "mg")}.
Solver tolerances and budgets can be overridden. Sensitivity tolerances,
fit bounds, observation error, and the units of timestamps and amounts
are supplied by the caller. For the complete simulation and CSV workflow,
see the installed HTML tutorial at
\code{system.file("doc", "dose-simulation-and-fitting.html", package = "qspquest")}
in the installed package.
}
\examples{
run_request(end = 12, time_unit = "h", samples = c(0, 1, 4, 12),
  administrations = list(bolus_dose("central", time = 0, amount = 6,
                                    time_unit = "h", amount_unit = "mg")))

q <- function(value, unit) list(value = value, unit = unit)
template <- individual_fit_request(
  bounds = list(list(parameter = "cl", lower = q(0.05, "L/h"),
                     upper = q(1.2, "L/h"))),
  derivative_absolute_tolerances = list(cl = list(central = q(1e-9, "mg.h/L")))
)
}
\seealso{\code{\link{simulate_model}}, \code{\link{fit_model}},
\code{\link{nonmem_requests}}, \code{\link{individual_fit_data_requests}}}
