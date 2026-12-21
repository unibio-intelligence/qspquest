//! Pharmacology execution engine. Native simulation and bounded fitting API.
pub mod analysis;
mod capabilities;
pub mod compile;
pub mod discrete_fit;
pub mod document;
pub mod hmm;
pub mod language;
pub mod linear_pk;
pub mod probit_normal;
pub mod runtime;
mod sampled_accuracy;
mod solver_equations;
pub mod steady_state;
use diffsol::NalgebraLU;
use diffsol::{NalgebraMat, OdeBuilder, OdeSolverMethod};
use qspquest_core::run::Solver;
pub use qspquest_core::{Budgets, Error, ErrorCode, Event, Protocol, Sample};
use std::cell::{Cell, RefCell};

/// Diffsol package and source: an exact Git revision in QSPQuest builds, or
/// the crates.io release selected by the consuming workspace.
pub(crate) const DIFFSOL_BACKEND_VERSION: &str = env!("QSPQUEST_DIFFSOL_BACKEND");

/// SHA-256 of the engine source inputs, computed by `build.rs` for this build.
/// Run identities report the same value as `compiler_source_sha256`.
pub const COMPILER_SOURCE_SHA256: &str = env!("QSPQUEST_SOURCE_SHA256");

/// Constant-coefficient interval propagation used by the common event driver.
/// The driver retains ownership of event ordering, observations and budgets.
pub trait IntervalPropagator {
    fn propagate(&self, amounts: &[f64], rates: &[f64], duration: f64) -> Result<Vec<f64>, Error>;
}

/// Models supply equations and directional Jacobian products; the event driver
/// supplies rates in the model state/time basis.
pub trait Model {
    /// Conservative structural Jacobian dependencies, including entries zero at initialization.
    fn jacobian_sparsity(&self) -> Option<Vec<(usize, usize)>> {
        None
    }
    /// Conservative default for callbacks; compiled equations can prove autonomy.
    fn rhs_depends_on_time(&self) -> bool {
        true
    }

    /// Opt in only when this propagator describes the complete current model.
    fn interval_propagator(&self) -> Option<&dyn IntervalPropagator> {
        None
    }

    // Root-enabled models supply one continuous guard per active declaration.
    fn root_count(&self) -> usize {
        0
    }
    /// Crossing direction that fires the guard at `index`.
    fn root_direction(&self, _index: usize) -> qspquest_core::model::RootDirection {
        qspquest_core::model::RootDirection::Either
    }
    fn root_values(
        &self,
        _time: f64,
        _state: &[f64],
        _fired: &[bool],
        _values: &mut [f64],
    ) -> Result<(), Error> {
        Err(Error::new(
            ErrorCode::Unsupported,
            "model has no root guards",
        ))
    }
    /// Returns the reset target when the intervention overwrites a state.
    fn trigger_root(
        &self,
        _index: usize,
        _time: f64,
        _state: &mut [f64],
    ) -> Result<Option<usize>, Error> {
        Err(Error::new(
            ErrorCode::Unsupported,
            "model has no root interventions",
        ))
    }

    fn check_delivery(&self, _event: &Event) -> Result<(), Error> {
        Ok(())
    }
    fn validate(&self) -> Result<(), Error>;
    /// Binding discontinuities are fixed in advance and never inferred from solver callbacks.
    fn discontinuities(&self) -> &[f64] {
        &[]
    }
    /// Times where the ODE right-hand side changes. A model may have additional
    /// smooth checkpoints in `discontinuities` that still split integration.
    fn rhs_jump_times(&self) -> &[f64] {
        self.discontinuities()
    }
    /// Called after the pre-event state is captured, before resets and doses.
    fn enter_boundary(&self, _time: f64) -> Result<(), Error> {
        Ok(())
    }
    fn initial(&self) -> Vec<f64>;
    /// Validate a physical state after accepted steps, dense output and discrete
    /// updates. This deliberately excludes Newton iterates and rejected steps.
    fn check_state(&self, _time: f64, _state: &[f64]) -> Result<(), Error> {
        Ok(())
    }
    /// Validate a state that numerical integration produced or carried forward.
    /// `absolute_tolerances` holds the per-state absolute tolerance of the solve.
    /// A model may accept bound violations no larger than that tolerance; values
    /// are never altered. The default applies the strict `check_state`.
    fn check_integrated_state(
        &self,
        time: f64,
        state: &[f64],
        _absolute_tolerances: &[f64],
    ) -> Result<(), Error> {
        self.check_state(time, state)
    }

    fn dose_scale(&self, state: usize) -> Option<f64>;
    /// Apply a fixed-time bolus, including any augmented-state jump derivatives.
    fn apply_bolus(
        &self,
        _time: f64,
        target: usize,
        amount: f64,
        state: &mut [f64],
    ) -> Result<(), Error> {
        let scale = self
            .dose_scale(target)
            .ok_or_else(|| Error::new(ErrorCode::InvalidInput, "unsupported bolus target"))?;
        *state
            .get_mut(target)
            .ok_or_else(|| Error::new(ErrorCode::InvalidInput, "invalid bolus target"))? +=
            amount * scale;
        Ok(())
    }
    /// `Set` assigns a constant, so the reset state has zero parameter
    /// derivative; `Multiply` scales the state by a constant factor, so its
    /// derivative scales by the same factor.
    fn apply_reset(
        &self,
        time: f64,
        target: usize,
        value: f64,
        operation: qspquest_core::ResetOperation,
        state: &mut [f64],
    ) -> Result<(), Error> {
        let x = state
            .get_mut(target)
            .ok_or_else(|| Error::new(ErrorCode::InvalidInput, "invalid reset target"))?;
        *x = match operation {
            qspquest_core::ResetOperation::Set => value,
            qspquest_core::ResetOperation::Multiply => multiply_reset(time, *x, value)?,
        };
        Ok(())
    }
    /// Receive the unscaled input rate so zero dose scales retain their derivatives.
    fn accumulate_infusion_rate(
        &self,
        _time: f64,
        target: usize,
        rate: f64,
        rates: &mut [f64],
    ) -> Result<(), Error> {
        let scale = self
            .dose_scale(target)
            .ok_or_else(|| Error::new(ErrorCode::InvalidInput, "unsupported infusion target"))?;
        *rates
            .get_mut(target)
            .ok_or_else(|| Error::new(ErrorCode::InvalidInput, "invalid infusion target"))? +=
            rate * scale;
        Ok(())
    }
    fn rhs(&self, time: f64, x: &[f64], rate: &[f64], out: &mut [f64]) -> Result<(), Error>;
    fn jac_mul(
        &self,
        time: f64,
        x: &[f64],
        rates: &[f64],
        v: &[f64],
        out: &mut [f64],
    ) -> Result<(), Error>;
}

/// Invariant slack permits zero for strict discrete updates.
pub(crate) fn validate_invariant_tolerances(
    tolerances: &[f64],
    state_count: usize,
) -> Result<(), Error> {
    if tolerances.len() != state_count
        || tolerances
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
    {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            "invariant tolerances must be finite, nonnegative and match every state",
        ));
    }
    Ok(())
}

fn check_after_reset(
    model: &impl Model,
    time: f64,
    state: &[f64],
    tolerances: &[f64],
    target: usize,
) -> Result<(), Error> {
    // Validate the reset value strictly. Retain integration slack for other states.
    let mut tolerances = tolerances.to_vec();
    if let Some(tolerance) = tolerances.get_mut(target) {
        *tolerance = 0.0;
    }
    model.check_integrated_state(time, state, &tolerances)
}

const ROOTS_SEPARATED: &str = "root guards must cross continuously and be separated in time";

/// A root located inside an accepted step, with every guard at the step's two ends.
struct LocatedRoot {
    elapsed: f64,
    time: f64,
    root: usize,
    before: Vec<f64>,
    after: Vec<f64>,
}

fn crosses_zero(before: f64, after: f64) -> bool {
    before == 0.0 || after == 0.0 || before.is_sign_positive() != after.is_sign_positive()
}

fn sorted_unique(values: &mut Vec<f64>) {
    values.sort_by(f64::total_cmp);
    values.dedup();
}

trait ProtocolExt {
    fn validate<M: Model>(&self, model: &M) -> Result<(), Error>;
    fn boundaries(&self) -> Vec<f64>;
    fn has_event(&self, t: f64) -> bool;
}
impl ProtocolExt for Protocol {
    fn validate<M: Model>(&self, model: &M) -> Result<(), Error> {
        model.validate()?;
        if !self.start.is_finite()
            || !self.end.is_finite()
            || self.end <= self.start
            || !self.rtol.is_finite()
            || !self.atol.is_finite()
            || self.rtol <= 0.0
            || self.atol <= 0.0
        {
            return Err("end and tolerances must be finite and positive".into());
        }
        let initial = model.initial();
        model.check_state(self.start, &initial)?;
        if initial.is_empty() || initial.iter().any(|v| !v.is_finite()) {
            return Err("invalid initial state".into());
        }
        if self
            .samples
            .iter()
            .any(|t| !t.is_finite() || *t < self.start || *t > self.end)
        {
            return Err("sample outside simulation window".into());
        }
        let mut reset_orders = std::collections::BTreeSet::new();
        for e in &self.events {
            if !e.time().is_finite()
                || e.time() < self.start
                || e.time() > self.end
                || e.target() >= initial.len()
            {
                return Err("invalid dose".into());
            }
            if let Event::Reset {
                value,
                time,
                order,
                operation,
                ..
            } = e
            {
                if !value.is_finite() {
                    return Err("reset value must be finite".into());
                }
                if *operation == qspquest_core::ResetOperation::Multiply && *value < 0.0 {
                    return Err("multiply reset factor must be nonnegative".into());
                }
                if !reset_orders.insert((if *time == 0.0 { 0 } else { time.to_bits() }, *order)) {
                    return Err("simultaneous resets require distinct order values".into());
                }
                continue;
            }
            model.check_delivery(e)?;
            let amount = e.amount().expect("dose variant");
            if !amount.is_finite() || amount < 0.0 {
                return Err("invalid dose amount".into());
            }
            let scale = model
                .dose_scale(e.target())
                .ok_or("unsupported dose target")?;
            if !scale.is_finite() || scale < 0.0 || !(amount * scale).is_finite() {
                return Err("invalid dose scale or overflow".into());
            }
            if let Event::Infusion {
                time,
                amount,
                duration,
                ..
            } = e
            {
                if !duration.is_finite()
                    || *duration <= 0.0
                    || time + duration > self.end
                    || time + duration <= *time
                    || !(amount / duration * scale).is_finite()
                {
                    return Err("invalid infusion duration or rate".into());
                }
            }
        }
        Ok(())
    }
    fn boundaries(&self) -> Vec<f64> {
        let mut times = vec![self.start, self.end];
        for e in &self.events {
            times.push(e.time());
            if let Event::Infusion { time, duration, .. } = e {
                times.push(time + duration);
            }
        }
        sorted_unique(&mut times);
        times
    }
    fn has_event(&self, t: f64) -> bool {
        self.events.iter().any(|e| {
            e.time() == t || matches!(e, Event::Infusion{time,duration,..} if time+duration == t)
        })
    }
}

fn simulation_schedule<M: Model>(model: &M, protocol: &Protocol) -> (Vec<f64>, Vec<f64>) {
    let mut boundaries = protocol.boundaries();
    boundaries.extend_from_slice(model.discontinuities());
    sorted_unique(&mut boundaries);
    let mut samples = protocol.samples.clone();
    sorted_unique(&mut samples);
    (boundaries, samples)
}

/// Stored trajectory coordinates, without evaluating model callbacks or outputs.
fn simulation_rows<M: Model>(model: &M, protocol: &Protocol) -> Vec<(f64, &'static str)> {
    let (boundaries, samples) = simulation_schedule(model, protocol);
    let mut rows = Vec::new();
    for (index, &time) in boundaries.iter().enumerate() {
        if protocol.has_event(time) || model.discontinuities().contains(&time) {
            rows.push((time, "pre"));
        }
        rows.push((time, "post"));
        if let Some(&end) = boundaries.get(index + 1) {
            rows.extend(
                samples
                    .iter()
                    .copied()
                    .filter(|t| *t > time && *t < end)
                    .map(|t| (t, "post")),
            );
        }
    }
    rows
}

/// Scale a state or sensitivity by a reset factor, refusing overflow at the jump.
pub(crate) fn multiply_reset(time: f64, x: f64, factor: f64) -> Result<f64, Error> {
    let y = x * factor;
    if y.is_finite() {
        Ok(y)
    } else {
        let mut error = Error::new(ErrorCode::Domain, "multiply reset overflow");
        error.time = Some(time);
        Err(error)
    }
}

/// Segment only at true dosing discontinuities, never at ordinary sample times.
/// Every boundary has explicit pre/post output; observations elsewhere are post.
pub fn simulate<M: Model>(model: &M, protocol: &Protocol) -> Result<Vec<Sample>, Error> {
    simulate_with_budgets(model, protocol, Budgets::default())
}

pub fn simulate_with_budgets<M: Model>(
    model: &M,
    protocol: &Protocol,
    budgets: Budgets,
) -> Result<Vec<Sample>, Error> {
    simulate_with_absolute_tolerances(model, protocol, budgets, None)
}

pub(crate) fn simulate_with_absolute_tolerances<M: Model>(
    model: &M,
    protocol: &Protocol,
    budgets: Budgets,
    absolute_tolerances: Option<&[f64]>,
) -> Result<Vec<Sample>, Error> {
    simulate_with_solver(
        model,
        protocol,
        budgets,
        absolute_tolerances,
        Solver::DiffsolBdf,
    )
}

pub(crate) fn simulate_with_solver<M: Model>(
    model: &M,
    protocol: &Protocol,
    budgets: Budgets,
    absolute_tolerances: Option<&[f64]>,
    solver_choice: Solver,
) -> Result<Vec<Sample>, Error> {
    simulate_with_solver_accuracy(
        model,
        protocol,
        budgets,
        absolute_tolerances,
        solver_choice,
        false,
    )
}

/// Validate that a requested numerical method is available in the upstream backend.
pub fn validate_solver(solver: Solver) -> Result<(), Error> {
    if matches!(solver, Solver::DiffsolRosenbrock23 | Solver::DiffsolRodas5p) {
        return Err(Error::new(ErrorCode::Unsupported,
            "diffsol_rosenbrock23 and diffsol_rodas5p are unavailable with upstream Diffsol; use diffsol_bdf or diffsol_esdirk34"));
    }
    Ok(())
}

pub(crate) fn validate_root_solver(
    count: usize,
    solver: Solver,
    sampled_accuracy: bool,
) -> Result<(), Error> {
    if count > 0 && (!matches!(solver, Solver::DiffsolBdf) || sampled_accuracy) {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "root events require diffsol_bdf with local error control",
        ));
    }
    Ok(())
}

pub(crate) fn simulate_with_solver_accuracy<M: Model>(
    model: &M,
    protocol: &Protocol,
    budgets: Budgets,
    absolute_tolerances: Option<&[f64]>,
    solver_choice: Solver,
    sampled_accuracy: bool,
) -> Result<Vec<Sample>, Error> {
    validate_solver(solver_choice)?;
    validate_root_solver(model.root_count(), solver_choice, sampled_accuracy)?;
    let pattern = model.jacobian_sparsity();
    if pattern.is_some() && model.initial().len() >= 64 {
        simulate_matrix::<M, diffsol::FaerSparseMat<f64>, diffsol::FaerSparseLU<f64>>(
            model,
            protocol,
            budgets,
            absolute_tolerances,
            solver_choice,
            sampled_accuracy,
        )
    } else {
        simulate_matrix::<M, NalgebraMat<f64>, NalgebraLU<f64>>(
            model,
            protocol,
            budgets,
            absolute_tolerances,
            solver_choice,
            sampled_accuracy,
        )
    }
}
/// Static driver admission shared by scientific preparation and integration.
/// No RHS, Jacobian, interval propagation or trajectory output is evaluated.
fn prepare_simulation<M: Model>(
    model: &M,
    protocol: &Protocol,
    budgets: Budgets,
    absolute_tolerances: Option<&[f64]>,
) -> Result<Vec<f64>, Error> {
    let event_count = protocol
        .events
        .len()
        .checked_add(model.discontinuities().len())
        .and_then(|count| count.checked_add(model.root_count()))
        .ok_or_else(|| Error::new(ErrorCode::WorkBudget, "event count overflow"))?;
    if event_count > budgets.events {
        return Err(Error::new(
            ErrorCode::WorkBudget,
            "event count exceeds budget",
        ));
    }
    if model
        .discontinuities()
        .iter()
        .any(|t| !t.is_finite() || *t < protocol.start || *t > protocol.end)
        || model.discontinuities().windows(2).any(|w| w[0] >= w[1])
    {
        return Err("invalid binding discontinuities".into());
    }
    protocol.validate(model)?;
    let state = model.initial();
    let n = state.len();
    let scalar = [protocol.atol];
    let tolerances = absolute_tolerances.unwrap_or(&scalar);
    if (absolute_tolerances.is_some() && tolerances.len() != n)
        || tolerances.iter().any(|v| !v.is_finite() || *v <= 0.0)
    {
        return Err("absolute tolerances must be finite, positive and match every state".into());
    }
    // Each event adds at most two boundaries, with pre/post rows at each.
    let row_limit = event_count
        .checked_mul(4)
        .and_then(|v| v.checked_add(protocol.samples.len()))
        .and_then(|v| v.checked_add(2))
        .and_then(|v| v.checked_mul(n));
    if row_limit.is_none_or(|v| v > budgets.output_values) {
        return Err(Error::new(
            ErrorCode::OutputBudget,
            "requested output exceeds budget",
        ));
    }
    Ok(state)
}
fn simulate_matrix<M, Mat, LS>(
    model: &M,
    protocol: &Protocol,
    budgets: Budgets,
    absolute_tolerances: Option<&[f64]>,
    solver_choice: Solver,
    sampled_accuracy: bool,
) -> Result<Vec<Sample>, Error>
where
    M: Model,
    Mat: diffsol::Matrix<T = f64>,
    LS: diffsol::LinearSolver<Mat>,
    Mat::V: diffsol::DefaultDenseMatrix<T = f64, C = Mat::C>,
    for<'b> &'b Mat::V: diffsol::VectorRef<Mat::V>,
    for<'b> &'b Mat: diffsol::matrix::MatrixRef<Mat>,
{
    use diffsol::Vector;
    let mut state = prepare_simulation(model, protocol, budgets, absolute_tolerances)?;
    let n = state.len();
    let scalar = [protocol.atol];
    let tolerances = absolute_tolerances.unwrap_or(&scalar);
    // Use the solve's per-state absolute tolerances as invariant slack;
    // this does not establish a bound on the trajectory's global error.
    let invariant_tolerances = if tolerances.len() == n {
        tolerances.to_vec()
    } else {
        vec![protocol.atol; n]
    };
    let callbacks = Cell::new(0u64);
    let first_error = RefCell::new(None::<Error>);
    let guarded =
        |time: f64, out: &mut [f64], evaluate: &dyn Fn(&mut [f64]) -> Result<(), Error>| {
            let count = callbacks.get().saturating_add(1);
            callbacks.set(count);
            if first_error.borrow().is_none() {
                let result = if count > budgets.solver_callbacks {
                    Err(Error::new(
                        ErrorCode::WorkBudget,
                        "solver callback budget exhausted",
                    ))
                } else {
                    evaluate(out).and_then(|()| {
                        if out.iter().any(|v| !v.is_finite()) {
                            Err(Error::new(ErrorCode::Domain, "non-finite model evaluation"))
                        } else {
                            Ok(())
                        }
                    })
                };
                if let Err(mut error) = result {
                    error.time = Some(time);
                    *first_error.borrow_mut() = Some(error);
                }
            }
            if first_error.borrow().is_some() {
                out.fill(f64::NAN);
            }
        };
    let solver_error = |error: diffsol::DiffsolError| {
        first_error
            .borrow()
            .clone()
            .unwrap_or_else(|| Error::new(ErrorCode::Solver, error.to_string()))
    };
    let (mut boundaries, samples) = simulation_schedule(model, protocol);
    let mut output = Vec::new();
    let mut stopped_infusions = std::collections::BTreeSet::new();
    let mut fired = vec![false; model.root_count()];
    let mut pending_root = None;
    let mut next = 0;
    while next < boundaries.len() {
        let t = boundaries[next];
        next += 1;
        let root_event = pending_root.take();
        model.check_integrated_state(t, &state, &invariant_tolerances)?;
        // Later boundaries start at the left limit, before their covariate
        // step. The first boundary starts with its initial bindings.
        let guard_snapshot = |state: &[f64], fired: &[bool]| -> Result<Option<Vec<f64>>, Error> {
            if fired.iter().all(|done| *done) {
                return Ok(None);
            }
            let mut values = vec![0.0; fired.len()];
            guarded(t, &mut values, &|out| {
                model.root_values(t, state, fired, out)
            });
            match first_error.borrow().clone() {
                Some(error) => Err(error),
                None => Ok(Some(values)),
            }
        };
        let first_boundary = next == 1;
        let mut guards_before = if first_boundary {
            None
        } else {
            guard_snapshot(&state, &fired)?
        };
        let mut record_crossing =
            |state: &[f64], fired: &[bool], queued: &mut Option<usize>| -> Result<(), Error> {
                let Some(after) = guard_snapshot(state, fired)? else {
                    return Ok(());
                };
                let Some(before) = guards_before.as_mut() else {
                    guards_before = Some(after);
                    return Ok(());
                };
                for (index, (previous, current)) in before.iter_mut().zip(after).enumerate() {
                    if fired[index] || root_event == Some(index) || current == 0.0 {
                        continue;
                    }
                    // An intermediate action can land exactly on the threshold.
                    // Keep the last strict side until a later action leaves it.
                    if *previous != 0.0
                        && previous.is_sign_positive() != current.is_sign_positive()
                        && model.root_direction(index).matches(*previous, current)
                    {
                        if queued.is_some_and(|other| other != index) {
                            let mut error = Error::new(
                                ErrorCode::Unsupported,
                                "two root guards cross at once from the same boundary changes; \
                                 separate their thresholds or the scheduled events",
                            );
                            error.time = Some(t);
                            return Err(error);
                        }
                        *queued = Some(index);
                    }
                    *previous = current;
                }
                Ok(())
            };
        let apply_root = |root, state: &mut [f64], fired: &mut [bool]| -> Result<(), Error> {
            if let Some(target) = model.trigger_root(root, t, state)? {
                check_after_reset(model, t, state, &invariant_tolerances, target)?;
            } else {
                model.check_integrated_state(t, state, &invariant_tolerances)?;
            }
            fired[root] = true;
            Ok(())
        };
        let mut queued_root = None;
        if root_event.is_some() || protocol.has_event(t) || model.discontinuities().contains(&t) {
            output.push(Sample {
                time: t,
                side: "pre".into(),
                values: state.clone(),
            });
        }
        model.enter_boundary(t)?;
        record_crossing(&state, &fired, &mut queued_root)?;
        let mut resets: Vec<_> = protocol
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Reset {
                    time,
                    target,
                    value,
                    order,
                    active_inputs,
                    operation,
                } if *time == t => Some((*order, *target, *value, *active_inputs, *operation)),
                _ => None,
            })
            .collect();
        resets.sort_by_key(|(order, ..)| *order);
        for (_, target, value, active_inputs, operation) in resets {
            model.apply_reset(t, target, value, operation, &mut state)?;
            match operation {
                // A set value is exact, so its target is checked strictly.
                qspquest_core::ResetOperation::Set => {
                    check_after_reset(model, t, &state, &invariant_tolerances, target)?
                }
                // A multiplied value is still an integrated value, checked with
                // the same slack as every later check of this state.
                qspquest_core::ResetOperation::Multiply => {
                    model.check_integrated_state(t, &state, &invariant_tolerances)?
                }
            }
            record_crossing(&state, &fired, &mut queued_root)?;
            if active_inputs == qspquest_core::ActiveInputs::StopTarget {
                for (id, event) in protocol.events.iter().enumerate() {
                    if matches!(event,Event::Infusion{time,target:input_target,duration,..} if *input_target==target&&*time<t&&t<*time+*duration)
                    {
                        stopped_infusions.insert(id);
                    }
                }
            }
        }
        if let Some(root) = root_event {
            apply_root(root, &mut state, &mut fired)?;
            record_crossing(&state, &fired, &mut queued_root)?;
        }
        for e in &protocol.events {
            if let Event::Bolus {
                time,
                target,
                amount,
            } = e
            {
                if *time == t {
                    model.apply_bolus(t, *target, *amount, &mut state)?;
                    model.check_integrated_state(t, &state, &invariant_tolerances)?;
                    record_crossing(&state, &fired, &mut queued_root)?;
                }
            }
        }
        if state.iter().any(|x| !x.is_finite()) {
            return Err("combined bolus overflow".into());
        }
        // A crossing stays queued through later scheduled actions. A root
        // action can queue another guard after its own state change.
        while let Some(root) = queued_root.take() {
            apply_root(root, &mut state, &mut fired)?;
            record_crossing(&state, &fired, &mut queued_root)?;
        }
        output.push(Sample {
            time: t,
            side: "post".into(),
            values: state.clone(),
        });
        if next == boundaries.len() {
            break;
        }
        let end = boundaries[next];
        let mut rates = vec![0.0; n];
        for (id, e) in protocol.events.iter().enumerate() {
            if stopped_infusions.contains(&id) {
                continue;
            }
            if let Event::Infusion {
                time,
                target,
                amount,
                duration,
            } = e
            {
                if *time <= t && t < time + duration {
                    model.accumulate_infusion_rate(t, *target, amount / duration, &mut rates)?;
                }
            }
        }
        if rates.iter().chain(state.iter()).any(|x| !x.is_finite()) {
            return Err("combined event overflow".into());
        }
        let mut eval: Vec<f64> = samples
            .iter()
            .copied()
            .filter(|x| *x > t && *x < end)
            .collect();
        eval.push(end);
        if let Some(propagator) = model
            .interval_propagator()
            .filter(|_| model.root_count() == 0)
        {
            // Every sample is evaluated from the same interval origin; adding
            // observations must not alter subsequent trajectory values.
            let initial = state.clone();
            for time in eval {
                let count = callbacks.get().saturating_add(1);
                callbacks.set(count);
                if count > budgets.solver_callbacks {
                    let mut error = Error::new(
                        ErrorCode::WorkBudget,
                        "analytic propagation budget exhausted",
                    );
                    error.time = Some(time);
                    return Err(error);
                }
                let values =
                    propagator
                        .propagate(&initial, &rates, time - t)
                        .map_err(|mut error| {
                            error.time = Some(time);
                            error
                        })?;
                if values.len() != n || values.iter().any(|v| !v.is_finite()) {
                    let mut error =
                        Error::new(ErrorCode::Domain, "invalid analytic propagation result");
                    error.time = Some(time);
                    return Err(error);
                }
                model.check_state(time, &values)?;
                if time == end {
                    state = values;
                } else {
                    output.push(Sample {
                        time,
                        side: "post".into(),
                        values,
                    });
                }
            }
            continue;
        }
        let initial = state.clone();
        // Integrate elapsed interval time so tiny accepted steps can advance
        // even when the scientific clock has a large positive/negative origin.
        // Model callbacks and all reported observations retain absolute time.
        let interval_duration = end - t;
        if !interval_duration.is_finite() || interval_duration <= 0.0 {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "invalid interval duration",
            ));
        }
        let monitor = fired.iter().any(|done| !done);
        if monitor {
            let mut start_values = vec![0.0; fired.len()];
            guarded(t, &mut start_values, &|out| {
                model.root_values(t, &state, &fired, out)
            });
            if let Some(error) = first_error.borrow().clone() {
                return Err(error);
            }
            if start_values.contains(&0.0) {
                let mut error = Error::new(
                    ErrorCode::Unsupported,
                    "root guard is zero at an interval start; choose a strict starting side",
                );
                error.time = Some(t);
                return Err(error);
            }
        }
        let mut located_root = None;
        let equations = solver_equations::Equations::<Mat, _, _, _>::new(
            initial,
            model.jacobian_sparsity(),
            |x: &[f64], elapsed: f64, y: &mut [f64]| {
                let time = t + elapsed;
                guarded(time, y, &|out| model.rhs(time, x, &rates, out))
            },
            |x: &[f64], elapsed: f64, v: &[f64], y: &mut [f64]| {
                let time = t + elapsed;
                guarded(time, y, &|out| model.jac_mul(time, x, &rates, v, out))
            },
            monitor.then_some((fired.len(), |x: &[f64], elapsed: f64, y: &mut [f64]| {
                let time = t + elapsed;
                guarded(time, y, &|out| model.root_values(time, x, &fired, out))
            })),
        )
        .map_err(&solver_error)?;
        let mut problem = OdeBuilder::<Mat>::new()
            .t0(0.0)
            .rtol(protocol.rtol)
            .atol(tolerances.iter().copied())
            .build_from_eqn(equations)
            .map_err(&solver_error)?;
        if let Some(error) = first_error.borrow().clone() {
            return Err(error);
        }
        // All methods share the same event driver, dense observation handling,
        // callback budget, and validation of physical states. Only the solver
        // construction and nonlinear failure control differ.
        macro_rules! integrate_interval {
            ($constructor:expr, $configure:expr, $stop:expr) => {{
                let constructor_result = $constructor;
                let mut solver = constructor_result.map_err(&solver_error)?;
                if let Some(error) = first_error.borrow().clone() {
                    return Err(error);
                }
                // Permit any representable step; progress and callback guards
                // below bound the solve when tolerances are very small.
                solver.config_mut().minimum_timestep = 0.0;
                // Every accepted step evaluates callbacks; the shared callback
                // budget is the execution limit across all smooth intervals.
                solver.config_mut().maximum_number_timesteps =
                    usize::try_from(budgets.solver_callbacks).unwrap_or(usize::MAX);
                $configure(&mut solver);
                $stop(&mut solver).map_err(|source| {
                    let mut error = solver_error(source);
                    if error.time.is_none() {
                        error.time = Some(t);
                    }
                    error
                })?;
                let mut column = 0;
                while column < eval.len() {
                    let previous_time = solver.state().t;
                    let step_result = solver.step();
                    let reached_reason = step_result.map_err(|source| {
                        let mut error = first_error.borrow().clone()
                            .unwrap_or_else(|| solver_error(source));
                        if error.time.is_none() {
                            error.time = Some(t + previous_time);
                        }
                        error
                    })?;
                    if let Some(error) = first_error.borrow().clone() {
                        return Err(error);
                    }
                    let reached = solver.state().t;
                    let located = if let diffsol::OdeSolverStopReason::RootFound(elapsed, root) = reached_reason {
                        let time = if elapsed == interval_duration { end } else { t + elapsed };
                        if !time.is_finite() || time <= t || time > end || fired.get(root) != Some(&false) {
                            return Err(Error::new(ErrorCode::Solver, "invalid root location or repeated event"));
                        }
                        // Guard values at both ends of the accepted step bracket the crossing.
                        let left_state = solver.interpolate(previous_time)
                            .map_err(&solver_error)?.clone_as_vec();
                        let right_state = solver.state().y.clone_as_vec();
                        let mut before = vec![0.0; fired.len()];
                        let mut after = vec![0.0; fired.len()];
                        guarded(t + previous_time, &mut before, &|out| {
                            model.root_values(t + previous_time, &left_state, &fired, out)
                        });
                        guarded(t + reached, &mut after, &|out| {
                            model.root_values(t + reached, &right_state, &fired, out)
                        });
                        if let Some(error) = first_error.borrow().clone() {
                            return Err(error);
                        }
                        if model.root_direction(root).matches(before[root], after[root]) {
                            Some(LocatedRoot { elapsed, time, root, before, after })
                        } else {
                            // A crossing against the declared direction leaves the guard armed and
                            // integration continues from the step end. No other guard may cross in
                            // this step, because the solver resumes its search from the step end.
                            let crosses = (0..fired.len()).any(|index| {
                                index != root && !fired[index] && crosses_zero(before[index], after[index])
                            });
                            if crosses {
                                let mut error = Error::new(ErrorCode::Unsupported, ROOTS_SEPARATED);
                                error.time = Some(time);
                                return Err(error);
                            }
                            model.check_integrated_state(t + reached, &right_state, &invariant_tolerances)?;
                            // Marking the state modified restarts the solver's root bracket at the
                            // step end; the stop time is restored by the solver's next step.
                            let _ = solver.state_mut();
                            None
                        }
                    } else {
                        model.check_integrated_state(
                            t + reached,
                            &solver.state().y.clone_as_vec(),
                            &invariant_tolerances,
                        )?;
                        None
                    };
                    if !reached.is_finite() || reached <= previous_time {
                        let mut error = Error::new(
                            ErrorCode::Solver,
                            format!("solver made no forward progress: elapsed_previous={previous_time}, elapsed_reached={reached}, next_step={}, interval_origin={t}, interval_end={end}", solver.state().h),
                        );
                        error.time = Some(t + previous_time);
                        return Err(error);
                    }
                    while column < eval.len() && eval[column] - t <= reached
                        && located.as_ref().is_none_or(|root| eval[column] < root.time) {
                        let time = eval[column];
                        let values = solver
                            .interpolate(time - t)
                            .map_err(&solver_error)?
                            .clone_as_vec();
                        model.check_integrated_state(time, &values, &invariant_tolerances)?;
                        column += 1;
                        if values.iter().any(|x| !x.is_finite()) {
                            return Err("nonfinite solve".into());
                        }
                        if time == end {
                            state = values;
                        } else {
                            output.push(Sample {
                                time,
                                side: "post".into(),
                                values,
                            });
                        }
                    }
                    if let Some(LocatedRoot { elapsed, time, root, before, after }) = located {
                        state = solver.interpolate(elapsed).map_err(&solver_error)?.clone_as_vec();
                        model.check_integrated_state(time, &state, &invariant_tolerances)?;
                        let mut values = vec![0.0; fired.len()];
                        guarded(time, &mut values, &|out| model.root_values(time, &state, &fired, out));
                        if let Some(error) = first_error.borrow().clone() {
                            return Err(error);
                        }
                        // Acceptance is relative to each guard's change over the step, so it does
                        // not depend on the readout's unit or the threshold's magnitude. It widens
                        // to the root finder's time tolerance for small steps late in long intervals.
                        let span = reached - previous_time;
                        let time_tolerance = 100.0 * f64::EPSILON * (reached.abs() + span);
                        let relative = 1e-6_f64.max(4.0 * time_tolerance / span);
                        let resolved = |index: usize| {
                            values[index].abs() <= relative * before[index].abs().max(after[index].abs())
                        };
                        let overlapping = (0..fired.len()).any(|index| {
                            index != root && !fired[index] && crosses_zero(before[index], after[index]) && resolved(index)
                        });
                        if !resolved(root) || overlapping {
                            let mut error = Error::new(ErrorCode::Unsupported, ROOTS_SEPARATED);
                            error.time = Some(time);
                            return Err(error);
                        }
                        located_root = Some((time, root));
                        break;
                    }
                }
            }};
        }
        // Reuse the shared convergence policy for every numerical method.
        // Restart only this smooth interval; dose/reset events are applied once
        // by the outer driver. Callback counts and errors are never reset.
        let interval_initial = state.clone();
        let original_atol = problem.atol.clone();
        let output_start = output.len();
        let mut solve_interval = |factor| {
            state.clone_from(&interval_initial);
            located_root = None;
            output.truncate(output_start);
            problem.rtol = protocol.rtol * factor;
            problem.atol = original_atol.clone();
            problem.atol *= diffsol::scale(factor);
            match solver_choice {
                Solver::DiffsolBdf => integrate_interval!(
                    problem.bdf::<LS>(),
                    |solver: &mut diffsol::Bdf<_, _>| {
                        solver.config_mut().maximum_newton_fails =
                            budgets.solver_callbacks.min(2_000) as usize;
                    },
                    |solver: &mut diffsol::Bdf<_, _>| solver.set_stop_time(interval_duration)
                ),
                Solver::DiffsolEsdirk34 => integrate_interval!(
                    problem.esdirk34::<LS>(),
                    |solver: &mut diffsol::Sdirk<_, _, _>| {
                        solver.config_mut().maximum_newton_fails =
                            budgets.solver_callbacks.min(2_000) as usize;
                    },
                    |solver: &mut diffsol::Sdirk<_, _, _>| solver.set_stop_time(interval_duration)
                ),
                Solver::DiffsolTrBdf2 => integrate_interval!(
                    problem.tr_bdf2::<LS>(),
                    |solver: &mut diffsol::Sdirk<_, _, _>| {
                        solver.config_mut().maximum_newton_fails =
                            budgets.solver_callbacks.min(2_000) as usize;
                    },
                    |solver: &mut diffsol::Sdirk<_, _, _>| solver.set_stop_time(interval_duration)
                ),
                Solver::DiffsolTsit45 => integrate_interval!(
                    problem.tsit45(),
                    |_solver: &mut _| {},
                    |solver: &mut diffsol::ExplicitRk<_, _>| solver
                        .set_stop_time(interval_duration)
                ),
                Solver::DiffsolRosenbrock23 | Solver::DiffsolRodas5p => {
                    return Err(Error::new(ErrorCode::Unsupported,
                        "requested solver is unavailable with upstream Diffsol; use diffsol_bdf or diffsol_esdirk34"));
                }
                Solver::AnalyticLinearPk => {
                    return Err(Error::new(
                        ErrorCode::Unsupported,
                        "analytic_linear_pk requires a linear_pk declaration",
                    ));
                }
            }
            Ok(output[output_start..]
                .iter()
                .map(|row| row.values.clone())
                .chain(std::iter::once(state.clone()))
                .collect())
        };
        if sampled_accuracy || matches!(solver_choice, Solver::DiffsolTrBdf2) {
            sampled_accuracy::refine_sampled_trajectory(
                protocol.rtol,
                tolerances,
                if sampled_accuracy { 8 } else { 6 },
                if sampled_accuracy { 0.25 } else { 1.0 },
                &mut solve_interval,
                |source| {
                    let mut error = Error::new(ErrorCode::Solver, source);
                    error.time = Some(end);
                    error
                },
            )?;
        } else {
            solve_interval(1.0)?;
        }
        if let Some((time, root)) = located_root {
            if time < end {
                boundaries.insert(next, time);
            }
            pending_root = Some(root);
        }
    }
    Ok(output)
}

#[cfg(test)]
mod solver_support_tests {
    use super::*;
    #[test]
    fn unavailable_methods_have_actionable_errors() {
        for solver in [Solver::DiffsolRosenbrock23, Solver::DiffsolRodas5p] {
            let error = validate_solver(solver).unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert!(error.message.contains("diffsol_bdf"));
        }
    }
}

#[cfg(test)]
#[path = "../tests/fixture_support/mod.rs"]
mod test_fixture;
