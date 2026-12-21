//! Resolve root guards and interventions against ordinary typed outputs and state targets.
use super::{invalid, BoundDocument, Model, ModelDocument};
use qspquest_core::{
    model::{DeliveryMode, RootAction, RootDirection},
    units::Unit,
    Error,
};
use std::collections::BTreeSet;

#[derive(Debug)]
pub(super) struct Binding {
    output: usize,
    threshold: f64,
    scale: f64,
    direction: RootDirection,
    action: Action,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Reset { target: usize, value: f64 },
    Bolus { target: usize, amount: f64 },
}

fn value_in(quantity: &qspquest_core::model::Quantity, unit: &str) -> Result<f64, Error> {
    Unit::parse(&quantity.unit)?.convert(quantity.value, Unit::parse(unit)?)
}

/// Root interventions act outside the scheduled-administration record, so they
/// cannot coexist with features derived from that record. The compiler checks
/// this before dispatch, because lowered documents drop those declarations.
pub(super) fn validate_scope(document: &ModelDocument) -> Result<(), Error> {
    if document.root_events.is_empty() {
        return Ok(());
    }
    if !document.dose_history.is_empty() || !document.dose_switches.is_empty() {
        return Err(Error::new(
            qspquest_core::ErrorCode::Unsupported,
            "root events cannot be combined with dose_history or dose_switches; \
             schedule the intervention as an administration instead",
        ));
    }
    Ok(())
}

pub(super) fn compile(document: &ModelDocument) -> Result<Vec<Binding>, Error> {
    if document.root_events.len() > 64 {
        return Err(invalid("a model supports at most 64 root events"));
    }
    let mut names = BTreeSet::new();
    let mut guards = BTreeSet::new();
    document
        .root_events
        .iter()
        .map(|event| {
            let mut compile = || {
                if !super::identifier(&event.name) || !names.insert(event.name.as_str()) {
                    return Err(invalid("root event names must be unique identifiers"));
                }
                let output = document
                    .outputs
                    .iter()
                    .position(|o| o.name == event.output)
                    .ok_or_else(|| invalid("root event guard must name a declared output"))?;
                let threshold = value_in(&event.threshold, &document.outputs[output].unit)?;
                let key = if threshold == 0.0 {
                    0
                } else {
                    threshold.to_bits()
                };
                if !guards.insert((output, key)) {
                    return Err(invalid(
                        "root events cannot share the same guard and threshold",
                    ));
                }
                let state = |name: &str| {
                    document
                        .states
                        .iter()
                        .enumerate()
                        .find(|(_, state)| state.name == name)
                        .ok_or_else(|| invalid("root event action must name a declared state"))
                };
                let action = match &event.action {
                    RootAction::Reset {
                        target,
                        value,
                        operation,
                    } => {
                        if *operation != qspquest_core::ResetOperation::Set {
                            return Err(Error::new(
                                qspquest_core::ErrorCode::Unsupported,
                                "root-event resets can only set their target; schedule a \
                                 multiply reset in regimen.resets instead",
                            ));
                        }
                        let (target, state) = state(target)?;
                        Action::Reset {
                            target,
                            value: value_in(value, &state.unit)?,
                        }
                    }
                    RootAction::Bolus { target, amount } => {
                        let (target, state) = state(target)?;
                        let dosing = state
                            .dosing
                            .as_ref()
                            .filter(|d| d.modes.contains(&DeliveryMode::Bolus))
                            .ok_or_else(|| {
                                invalid("root bolus requires a state with bolus dosing")
                            })?;
                        if dosing.lag.is_some() {
                            return Err(Error::new(
                                qspquest_core::ErrorCode::Unsupported,
                                "root bolus targets cannot declare dosing.lag; \
                                 target a state without a model lag",
                            ));
                        }
                        let amount = value_in(amount, &dosing.amount_unit)?;
                        if amount < 0.0 {
                            return Err(invalid("root bolus amount must be nonnegative"));
                        }
                        Action::Bolus { target, amount }
                    }
                };
                let scale = threshold.abs().max(1.0);
                Ok(Binding {
                    output,
                    threshold,
                    scale,
                    direction: event.direction,
                    action,
                })
            };
            compile().map_err(|mut error| {
                error.expression = Some(format!("root_events.{}", event.name));
                error
            })
        })
        .collect()
}

impl BoundDocument {
    pub(super) fn root_event_direction(&self, index: usize) -> RootDirection {
        self.compiled.root_events[index].direction
    }

    pub(super) fn evaluate_roots(
        &self,
        time: f64,
        state: &[f64],
        fired: &[bool],
        values: &mut [f64],
    ) -> Result<(), Error> {
        for ((binding, fired), value) in self.compiled.root_events.iter().zip(fired).zip(values) {
            *value = if *fired {
                1.0
            } else {
                let output = self.driver_outputs(time, state, Some(&[binding.output]))?[0];
                output / binding.scale - binding.threshold / binding.scale
            };
        }
        Ok(())
    }

    pub(super) fn apply_root_event(
        &self,
        index: usize,
        time: f64,
        state: &mut [f64],
    ) -> Result<Option<usize>, Error> {
        match self
            .compiled
            .root_events
            .get(index)
            .ok_or_else(|| invalid("unknown root event"))?
            .action
        {
            Action::Reset { target, value } => {
                self.apply_reset(
                    time,
                    target,
                    value,
                    qspquest_core::ResetOperation::Set,
                    state,
                )?;
                Ok(Some(target))
            }
            Action::Bolus { target, amount } => {
                self.apply_bolus(time, target, amount, state)?;
                Ok(None)
            }
        }
    }
}
