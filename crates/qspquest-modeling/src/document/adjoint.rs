//! Native reverse integration for a scalar weighted sum of sampled readouts.
use super::{
    invalid, quantity,
    sensitivity::{sensitivity_source, SensitivitySource},
    ModelDocument,
};
use crate::{
    compile::{units::CompileContext, Program, Symbol, SymbolKind, SymbolTable},
    runtime::{sensitivity::smooth_expression, units::UnitCompiledModel},
    Error, ErrorCode, Model,
};
use diffsol::{
    AdjointOdeSolverMethod, DenseMatrix, Matrix, NalgebraLU, NalgebraMat, OdeBuilder,
    OdeSolverMethod, OdeSolverState, OdeSolverStopReason, Vector,
};
use qspquest_core::{
    expression::Expr, identity::canonical_hash, model::Quantity, run::*, units::Unit,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
};

const CHECKPOINT_STEPS: usize = 128;

fn unsupported(message: &str) -> Error {
    Error::new(ErrorCode::Unsupported, message)
}

struct EvaluationBudget {
    used: Cell<u64>,
    maximum: u64,
    error: RefCell<Option<Error>>,
}

impl EvaluationBudget {
    fn charge(&self, time: f64) -> Result<(), Error> {
        let used = self.used.get().saturating_add(1);
        self.used.set(used);
        if used > self.maximum {
            let mut error = Error::new(ErrorCode::WorkBudget, "adjoint callback budget exhausted");
            error.time = Some(time);
            Err(error)
        } else {
            Ok(())
        }
    }

    fn callback(
        &self,
        time: f64,
        result: &mut [f64],
        evaluate: impl FnOnce(&mut [f64]) -> Result<(), Error>,
    ) {
        let mut first = self.error.borrow_mut();
        if first.is_none() {
            if let Err(mut error) =
                self.charge(time)
                    .and_then(|_| evaluate(result))
                    .and_then(|_| {
                        if result.iter().all(|x| x.is_finite()) {
                            Ok(())
                        } else {
                            Err(Error::new(ErrorCode::Domain, "nonfinite adjoint callback"))
                        }
                    })
            {
                error.time = Some(time);
                *first = Some(error);
            }
        }
        if first.is_some() {
            result.fill(f64::NAN);
        }
    }

    fn check(&self) -> Result<(), Error> {
        self.error.borrow().clone().map_or(Ok(()), Err)
    }

    fn solver_error(&self, error: diffsol::DiffsolError) -> Error {
        self.error
            .borrow()
            .clone()
            .unwrap_or_else(|| Error::new(ErrorCode::Solver, error.to_string()))
    }
}

fn referenced<'a>(expr: &'a Expr, names: &mut BTreeSet<&'a str>) {
    if let Expr::Symbol { name } = expr {
        names.insert(name);
    }
    for child in expr.children() {
        referenced(child, names);
    }
}

type Partial = (usize, Program);

fn partials(
    expr: &Expr,
    table: &SymbolTable,
    columns: &BTreeMap<&str, usize>,
    work: &mut usize,
) -> Result<Vec<Partial>, Error> {
    let mut symbols = BTreeSet::new();
    referenced(expr, &mut symbols);
    symbols
        .into_iter()
        .filter_map(|name| columns.get(name).map(|&column| (name, column)))
        .map(|(name, column)| {
            let program = Program::derivative_row_prechecked(expr, table, name)?;
            *work = work.saturating_add(program.instruction_count());
            if *work > 1_000_000 {
                return Err(Error::new(
                    ErrorCode::ExpressionLimit,
                    "adjoint partials exceed the instruction budget",
                ));
            }
            Ok((column, program))
        })
        .collect()
}

fn accumulate(
    partials: &[Partial],
    scale: f64,
    input: &[f64],
    output: &mut [f64],
    scratch: &mut [f64],
) -> Result<(), Error> {
    if scale != 0.0 {
        for (index, program) in partials {
            output[*index] += scale * program.evaluate_into(input, scratch)?;
        }
    }
    Ok(())
}

fn state_inputs(parameters: &[f64], state: &[f64], time: f64) -> Vec<f64> {
    let mut input = Vec::with_capacity(parameters.len() + state.len() * 2 + 1);
    input.extend_from_slice(parameters);
    input.extend_from_slice(state);
    input.push(time);
    input.resize(parameters.len() + state.len() * 2 + 1, 0.0);
    input
}

fn snapshot_partials(
    rows: &[Vec<Partial>],
    scale: f64,
    v: &[f64],
    input: &[f64],
    out: &mut [f64],
    scratch: &mut [f64],
) -> Result<(), Error> {
    out.fill(0.0);
    for (row, &v) in rows.iter().zip(v) {
        accumulate(row, scale * v, input, out, scratch)?;
    }
    Ok(())
}

/// Differentiate a unit-bearing weighted sum of smooth outputs at fixed sample times.
pub fn execute(document: &ModelDocument, request: &AdjointRequest) -> Result<AdjointResult, Error> {
    let run = &request.run;
    let regimen = &run.regimen;
    if !matches!(run.solver, Solver::DiffsolBdf)
        || !run.accuracy_control.is_local()
        || run.seed.is_some()
    {
        return Err(unsupported(
            "adjoints require diffsol_bdf with local error control and no seed",
        ));
    }
    if !document.root_events.is_empty()
        || !regimen.administrations.is_empty()
        || !regimen.resets.is_empty()
        || !regimen.covariate_changes.is_empty()
        || !regimen.checkpoints.is_empty()
    {
        return Err(unsupported(
            "adjoints require a smooth run without state jumps or changing bindings",
        ));
    }
    if !regimen.samples.is_empty() || regimen.observations.is_some() {
        return Err(invalid(
            "specify adjoint observation times in terms, rather than run.regimen",
        ));
    }
    let params = &request.with_respect_to;
    if params.is_empty()
        || params.len() > 256
        || params.iter().collect::<BTreeSet<_>>().len() != params.len()
    {
        return Err(invalid("select 1..256 distinct parameters for the adjoint"));
    }
    if request.terms.is_empty() || request.terms.len() > 1024 {
        return Err(invalid("specify 1..1024 adjoint objective terms"));
    }
    if run.budgets.solver_callbacks == 0
        || run.budgets.solver_callbacks > u32::MAX as u64
        || run.budgets.output_values > u32::MAX as usize
        || run.budgets.events > u32::MAX as usize
        || !(0.0 < regimen.rtol && regimen.rtol < 1.0)
    {
        return Err(invalid(
            "adjoint budgets must fit the native range and rtol must be in (0, 1)",
        ));
    }
    let SensitivitySource {
        primal,
        definition,
        outputs,
        expanded,
    } = sensitivity_source(document, params)?;
    if !primal.nonnegative_states.is_empty() {
        return Err(unsupported(
            "adjoints do not support models with trajectory invariants",
        ));
    }
    let n = definition.states.len();
    if n > 1024 {
        return Err(unsupported(
            "native dense adjoints support at most 1024 states",
        ));
    }
    let adjoint_atol = request.adjoint_atol.unwrap_or(1e-10);
    let gradient_atol = request.gradient_atol.unwrap_or(1e-10);
    if [adjoint_atol, gradient_atol]
        .iter()
        .any(|a| !a.is_finite() || *a <= 0.0)
    {
        return Err(invalid(
            "adjoint_atol and gradient_atol must be finite and positive",
        ));
    }
    let absolute = primal.absolute_tolerances(regimen)?;
    let scalar = [regimen.atol.unwrap_or(1.0)];
    let atol = absolute.as_deref().unwrap_or(&scalar);
    let bound = primal.bind_with_initial_states(
        &run.parameters,
        &regimen.covariates,
        &run.initial_states,
    )?;
    let binding_values = &bound.values[..definition.bindings.len()];
    let numeric = UnitCompiledModel::normalized_definition_mode(&definition, expanded)?;
    let normalize_time = |time: &Quantity| quantity(time)?.in_unit(definition.time_unit);
    let start = regimen
        .start
        .as_ref()
        .map(normalize_time)
        .transpose()?
        .unwrap_or(0.0);
    let end = normalize_time(&regimen.end)?;
    let duration = end - start;
    if !duration.is_finite() || duration <= 0.0 {
        return Err(invalid("adjoint time window must be finite and increasing"));
    }
    let output_unit = Unit::parse(&request.objective_unit)?;
    let mut terms = request
        .terms
        .iter()
        .map(|term| {
            let index = primal
                .output_names()
                .iter()
                .position(|name| name == &term.output)
                .ok_or_else(|| invalid(format!("unknown adjoint output {}", term.output)))?;
            let time = normalize_time(&term.time)?;
            if time < start || time > end {
                return Err(invalid("adjoint objective time is outside the run window"));
            }
            let weight =
                quantity(&term.weight)?.in_unit(output_unit.divide(outputs[index].unit)?)?;
            Ok((time, index, weight))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    terms.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut absolute_times: Vec<_> = terms.iter().map(|term| term.0).collect();
    absolute_times.push(end);
    absolute_times.dedup();
    let times: Vec<_> = absolute_times.iter().map(|time| time - start).collect();
    if times.windows(2).any(|pair| pair[0] >= pair[1])
        || absolute_times[0] > start && times[0] == 0.0
    {
        return Err(invalid(
            "distinct adjoint sample times collapse on the elapsed-time clock",
        ));
    }
    // Checkpointing retains a sparse history plus the current interpolation segment.
    let reserved_steps = usize::try_from(run.budgets.solver_callbacks).unwrap_or(usize::MAX);
    let rows = times
        .len()
        .saturating_mul(2)
        .saturating_add(CHECKPOINT_STEPS.saturating_mul(3))
        .saturating_add(
            reserved_steps
                .div_ceil(CHECKPOINT_STEPS)
                .saturating_add(2)
                .saturating_mul(16),
        );
    if rows.saturating_mul(n) > run.budgets.output_values {
        return Err(Error::new(
            ErrorCode::OutputBudget,
            "adjoint retained samples and checkpoints exceed output budget",
        ));
    }

    let independent = numeric
        .bindings
        .iter()
        .map(|name| Symbol {
            name: name.clone(),
            kind: SymbolKind::Parameter,
        })
        .collect::<Vec<_>>();
    let state_symbols = numeric
        .states
        .iter()
        .map(|state| Symbol {
            name: state.name.clone(),
            kind: SymbolKind::State,
        })
        .collect::<Vec<_>>();
    let mut symbols = independent.clone();
    symbols.extend(state_symbols.clone());
    symbols.push(Symbol {
        name: "time".into(),
        kind: SymbolKind::Time,
    });
    symbols.extend(numeric.states.iter().map(|state| Symbol {
        name: format!("input_{}", state.name),
        kind: SymbolKind::Input,
    }));
    let smooth_variables = state_symbols
        .iter()
        .map(|state| state.name.clone())
        .chain(params.iter().cloned())
        .chain(std::iter::once("time".into()))
        .collect::<BTreeSet<_>>();
    if numeric.states.iter().any(|s| {
        !smooth_expression(&s.rhs, &smooth_variables)
            || !smooth_expression(&s.initial, &smooth_variables)
    }) {
        return Err(unsupported(
            "adjoints require smooth dynamics and initial values",
        ));
    }
    let parameter_columns = params
        .iter()
        .enumerate()
        .map(|(i, name)| (name.as_str(), i))
        .collect();
    let state_columns = numeric
        .states
        .iter()
        .enumerate()
        .map(|(i, state)| (state.name.as_str(), i))
        .collect();
    let init_table = SymbolTable::new(&independent)?;
    let dynamics_table = SymbolTable::new(&symbols)?;
    let mut work = 0;
    let init = numeric
        .states
        .iter()
        .map(|state| {
            if run.initial_states.contains_key(&state.name) {
                Ok(Vec::new())
            } else {
                partials(&state.initial, &init_table, &parameter_columns, &mut work)
            }
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let state_jacobian = numeric
        .states
        .iter()
        .map(|state| partials(&state.rhs, &dynamics_table, &state_columns, &mut work))
        .collect::<Result<Vec<_>, Error>>()?;
    let parameter_jacobian = numeric
        .states
        .iter()
        .map(|state| partials(&state.rhs, &dynamics_table, &parameter_columns, &mut work))
        .collect::<Result<Vec<_>, Error>>()?;

    let mut readout_symbols = independent
        .iter()
        .zip(&definition.bindings)
        .map(|(symbol, binding)| (symbol.clone(), binding.unit))
        .collect::<Vec<_>>();
    readout_symbols.extend(
        state_symbols
            .iter()
            .zip(&definition.states)
            .map(|(symbol, state)| (symbol.clone(), state.unit)),
    );
    readout_symbols.push((
        Symbol {
            name: "time".into(),
            kind: SymbolKind::Time,
        },
        definition.time_unit,
    ));
    let readout_symbols = crate::compile::readout_symbols(&readout_symbols);
    let context = CompileContext::new(&readout_symbols)?;
    let readout_table = SymbolTable::new(
        &readout_symbols
            .iter()
            .map(|(symbol, _)| symbol.clone())
            .collect::<Vec<_>>(),
    )?;
    let mut readout_programs = BTreeMap::new();
    for index in terms.iter().map(|term| term.1).collect::<BTreeSet<_>>() {
        let output = &outputs[index];
        if !smooth_expression(&output.expression, &smooth_variables) {
            return Err(unsupported("adjoint objective outputs must be smooth"));
        }
        let normalized = context.normalize(&output.expression, output.unit, expanded)?;
        let program = Program::compile_prepared(&normalized, &readout_table, true, 16384)?;
        work = work.saturating_add(program.instruction_count());
        if work > 1_000_000 {
            return Err(Error::new(
                ErrorCode::ExpressionLimit,
                "adjoint readouts exceed the instruction budget",
            ));
        }
        let state = partials(&normalized, &readout_table, &state_columns, &mut work)?;
        let parameter = partials(&normalized, &readout_table, &parameter_columns, &mut work)?;
        readout_programs.insert(index, (program, state, parameter));
    }

    let scratch_size = init
        .iter()
        .chain(&state_jacobian)
        .chain(&parameter_jacobian)
        .flat_map(|partials| partials.iter().map(|(_, program)| program.workspace_size()))
        .chain(
            readout_programs
                .values()
                .flat_map(|(value, state, parameter)| {
                    std::iter::once(value.workspace_size()).chain(
                        state
                            .iter()
                            .chain(parameter)
                            .map(|(_, program)| program.workspace_size()),
                    )
                }),
        )
        .max()
        .unwrap_or(0);
    let scratch = RefCell::new(vec![0.0; scratch_size]);
    let budget = EvaluationBudget {
        used: Cell::new(0),
        maximum: run.budgets.solver_callbacks,
        error: RefCell::new(None),
    };
    let initial = bound.initial();
    let no_rates = vec![0.0; n];
    type Mat = NalgebraMat<f64>;
    type LS = NalgebraLU<f64>;
    let p = params
        .iter()
        .map(|name| {
            let index = numeric
                .bindings
                .iter()
                .position(|binding| binding == name)
                .expect("parameter validated");
            binding_values[index]
        })
        .collect::<Vec<_>>();
    let build_problem = |atol: &[f64]| {
        OdeBuilder::<Mat>::new()
            .p(p.iter().copied())
            .rtol(regimen.rtol)
            .atol(atol.iter().copied())
            .param_rtol(regimen.rtol)
            .param_atol([gradient_atol])
            .rhs_adjoint_implicit(
                |x: &[f64], _, t, out: &mut [f64]| {
                    budget.callback(start + t, out, |out| {
                        bound.rhs(start + t, x, &no_rates, out)
                    })
                },
                |x: &[f64], _, t, v: &[f64], out: &mut [f64]| {
                    budget.callback(start + t, out, |out| {
                        bound.jac_mul(start + t, x, &no_rates, v, out)
                    })
                },
                |x: &[f64], _, t, v: &[f64], out: &mut [f64]| {
                    budget.callback(start + t, out, |out| {
                        snapshot_partials(
                            &state_jacobian,
                            -1.0,
                            v,
                            &state_inputs(binding_values, x, start + t),
                            out,
                            &mut scratch.borrow_mut(),
                        )
                    })
                },
                |x: &[f64], _, t, v: &[f64], out: &mut [f64]| {
                    budget.callback(start + t, out, |out| {
                        snapshot_partials(
                            &parameter_jacobian,
                            -1.0,
                            v,
                            &state_inputs(binding_values, x, start + t),
                            out,
                            &mut scratch.borrow_mut(),
                        )
                    })
                },
            )
            .init_adjoint(
                |_, t, out: &mut [f64]| {
                    budget.callback(start + t, out, |out| {
                        out.copy_from_slice(&initial);
                        Ok(())
                    })
                },
                |_, t, v: &[f64], out: &mut [f64]| {
                    budget.callback(start + t, out, |out| {
                        snapshot_partials(
                            &init,
                            -1.0,
                            v,
                            binding_values,
                            out,
                            &mut scratch.borrow_mut(),
                        )
                    })
                },
                n,
            )
            .build()
            .map_err(|error| budget.solver_error(error))
    };
    let problem = build_problem(atol)?;
    // Diffsol uses the owning problem's state tolerance for the adjoint.
    // Checkpoint replay retains the original primal problem and tolerances.
    let reverse_problem = build_problem(&[adjoint_atol])?;
    let mut forward = problem
        .bdf::<LS>()
        .map_err(|error| budget.solver_error(error))?;
    forward.config_mut().maximum_newton_fails = budget.maximum.min(2000) as usize;
    forward.config_mut().minimum_timestep = 0.0;
    #[cfg(diffsol_step_limit)]
    {
        forward.config_mut().maximum_number_timesteps = budget.maximum as usize;
    }
    let (checkpointing, solution, reason) = forward
        .solve_dense_with_checkpointing(&times, Some(CHECKPOINT_STEPS))
        .map_err(|error| budget.solver_error(error))?;
    budget.check()?;
    if !matches!(reason, OdeSolverStopReason::TstopReached) {
        return Err(Error::new(
            ErrorCode::Solver,
            "adjoint primal solve ended before its terminal time",
        ));
    }
    let mut impulses = Mat::zeros(n, times.len(), Default::default());
    let mut direct = vec![0.0; params.len()];
    let mut objective: f64 = 0.0;
    let mut column = 0;
    let mut next_term = 0;
    for real_time in absolute_times {
        let values = (0..n)
            .map(|row| solution.get_index(row, column))
            .collect::<Vec<_>>();
        if values.iter().any(|value| !value.is_finite()) {
            return Err(Error::new(
                ErrorCode::Domain,
                "nonfinite adjoint primal sample",
            ));
        }
        let input =
            &state_inputs(binding_values, &values, real_time)[..binding_values.len() + n + 1];
        let mut lambda = vec![0.0; n];
        while terms.get(next_term).is_some_and(|term| term.0 == real_time) {
            let (_, output, weight) = terms[next_term];
            next_term += 1;
            budget.charge(real_time)?;
            let (value, state, parameter) = &readout_programs[&output];
            objective += weight * value.evaluate_into(input, &mut scratch.borrow_mut())?;
            accumulate(state, weight, input, &mut lambda, &mut scratch.borrow_mut())?;
            accumulate(
                parameter,
                weight,
                input,
                &mut direct,
                &mut scratch.borrow_mut(),
            )?;
        }
        for (row, value) in lambda.into_iter().enumerate() {
            impulses.set_index(row, column, value);
        }
        column += 1;
    }
    let mut backward = reverse_problem
        .bdf_solver_adjoint::<LS, _>(checkpointing, Some(forward), Some(1))
        .map_err(|error| budget.solver_error(error))?;
    backward.config_mut().maximum_newton_fails = budget.maximum.min(2000) as usize;
    backward.config_mut().minimum_timestep = 0.0;
    #[cfg(diffsol_step_limit)]
    {
        backward.config_mut().maximum_number_timesteps = budget.maximum as usize;
    }
    let (state, _) = backward
        .solve_adjoint_backwards_pass(&times, &[&impulses])
        .map_err(|error| budget.solver_error(error))?;
    budget.check()?;
    let gradient = state.as_ref().sg.clone_as_vec();
    if gradient.len() != params.len() || !objective.is_finite() {
        return Err(Error::new(ErrorCode::Domain, "invalid adjoint result"));
    }
    let gradient = params
        .iter()
        .zip(gradient)
        .zip(direct)
        .map(|((parameter, gradient), direct)| {
            let binding = primal
                .parameters
                .iter()
                .find(|p| p.name == *parameter)
                .expect("validated parameter");
            let value = gradient + direct;
            if !value.is_finite() {
                return Err(Error::new(ErrorCode::Domain, "nonfinite adjoint gradient"));
            }
            Ok(AdjointDerivative {
                parameter: parameter.clone(),
                derivative: Quantity {
                    value,
                    unit: format!("({})/({})", request.objective_unit, binding.default.unit),
                },
            })
        })
        .collect::<Result<_, Error>>()?;
    let mut identity = primal.prospective_identity(run, None, &bound)?;
    identity.run_request_hash = canonical_hash(&serde_json::json!({
        "schema": request.schema,
        "run_request_hash": identity.run_request_hash,
        "with_respect_to": request.with_respect_to,
        "objective_unit": request.objective_unit,
        "terms": request.terms,
        "adjoint_atol": adjoint_atol,
        "gradient_atol": gradient_atol,
    }))?;
    identity.algorithm = "bdf_sampled_adjoint".into();
    Ok(AdjointResult {
        schema: AdjointResultSchema::V01,
        objective: Quantity {
            value: objective,
            unit: request.objective_unit.clone(),
        },
        gradient,
        identity,
    })
}
