use qspquest_core::{
    model::Quantity,
    regimen::{Request, StateReset},
    ActiveInputs, Error,
};
use qspquest_modeling::{simulate, Event, Model, Protocol};
struct Decay;
impl Model for Decay {
    fn validate(&self) -> Result<(), Error> {
        Ok(())
    }
    fn initial(&self) -> Vec<f64> {
        vec![0.0, 0.0]
    }
    fn dose_scale(&self, target: usize) -> Option<f64> {
        if target < 2 {
            Some(1.0)
        } else {
            None
        }
    }
    fn rhs(&self, _: f64, x: &[f64], rates: &[f64], out: &mut [f64]) -> Result<(), Error> {
        for i in 0..2 {
            out[i] = -x[i] + rates[i];
        }
        Ok(())
    }
    fn jac_mul(
        &self,
        _: f64,
        _: &[f64],
        _: &[f64],
        v: &[f64],
        out: &mut [f64],
    ) -> Result<(), Error> {
        for i in 0..2 {
            out[i] = -v[i];
        }
        Ok(())
    }
}
fn protocol(events: Vec<Event>) -> Protocol {
    Protocol {
        start: 0.0,
        end: 5.0,
        samples: vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
        events,
        rtol: 1e-10,
        atol: 1e-12,
    }
}
fn reset(value: f64, order: u32, active_inputs: ActiveInputs) -> Event {
    Event::Reset {
        operation: qspquest_core::ResetOperation::Set,
        time: 2.0,
        target: 0,
        value,
        order,
        active_inputs,
    }
}
#[test]
fn reset_orders_precede_simultaneous_boluses_regardless_of_record_order() {
    let mut events = vec![
        Event::Bolus {
            time: 0.0,
            target: 0,
            amount: 10.0,
        },
        Event::Bolus {
            time: 2.0,
            target: 0,
            amount: 4.0,
        },
        reset(2.0, 20, ActiveInputs::Continue),
        reset(3.0, 10, ActiveInputs::Continue),
    ];
    let mut loose = protocol(events.clone());
    loose.rtol = 1e-8;
    loose.atol = 1e-10;
    let loose_rows = simulate(&Decay, &loose).unwrap();
    let rows = simulate(&Decay, &protocol(events.clone())).unwrap();
    events.reverse();
    assert_eq!(rows, simulate(&Decay, &protocol(events)).unwrap());
    let pre = rows
        .iter()
        .find(|r| r.time == 2.0 && r.side == "pre")
        .unwrap();
    let post = rows
        .iter()
        .find(|r| r.time == 2.0 && r.side == "post")
        .unwrap();
    assert!(
        (pre.values[0] - 10.0 * (-2.0f64).exp()).abs() < 1e-8,
        "actual {} expected {}",
        pre.values[0],
        10.0 * (-2.0f64).exp()
    );
    let loose_error = (loose_rows
        .iter()
        .find(|r| r.time == 2.0 && r.side == "pre")
        .unwrap()
        .values[0]
        - 10.0 * (-2.0f64).exp())
    .abs();
    assert!((pre.values[0] - 10.0 * (-2.0f64).exp()).abs() < loose_error);
    assert_eq!(post.values[0], 6.0);
    assert!((rows.last().unwrap().values[0] - 6.0 * (-3.0f64).exp()).abs() < 1e-8);
    assert!(simulate(
        &Decay,
        &protocol(vec![
            reset(1.0, 0, ActiveInputs::Continue),
            reset(2.0, 0, ActiveInputs::Continue)
        ])
    )
    .is_err());
}
#[test]
fn stopping_target_inputs_preserves_other_targets_and_new_same_time_infusions() {
    for rule in [ActiveInputs::Continue, ActiveInputs::StopTarget] {
        let events = vec![
            Event::Infusion {
                time: 0.0,
                target: 0,
                amount: 4.0,
                duration: 4.0,
            },
            Event::Infusion {
                time: 0.0,
                target: 1,
                amount: 8.0,
                duration: 4.0,
            },
            reset(0.0, 0, rule),
            Event::Infusion {
                time: 2.0,
                target: 0,
                amount: 4.0,
                duration: 2.0,
            },
        ];
        for row in simulate(&Decay, &protocol(events)).unwrap() {
            let t = row.time;
            let expected0 = if t < 2.0 || (t == 2.0 && row.side == "pre") {
                1.0 - (-t).exp()
            } else {
                let rate = if rule == ActiveInputs::Continue {
                    3.0
                } else {
                    2.0
                };
                rate * (1.0 - (-(t.min(4.0) - 2.0)).exp()) * (-(t - 4.0).max(0.0)).exp()
            };
            let expected1 = 2.0 * (1.0 - (-t.min(4.0)).exp()) * (-(t - 4.0).max(0.0)).exp();
            assert!(
                (row.values[0] - expected0).abs() < 2e-8,
                "{rule:?} {t} {}",
                row.side
            );
            assert!((row.values[1] - expected1).abs() < 2e-8);
        }
    }
}
#[test]
fn named_reset_values_use_state_units_and_share_the_event_budget() {
    let mut document: qspquest_core::model::ModelDocument = serde_json::from_str(include_str!(
        "../../../../conformance/models/synthetic-one-compartment.json"
    ))
    .unwrap();
    document.states[0].dosing = None; // Resetting a state does not require a dosing mapping.
    let compiled = qspquest_modeling::document::CompiledDocument::compile(&document).unwrap();
    let q = |value, unit: &str| Quantity {
        value,
        unit: unit.into(),
    };
    let mut request = Request {
        checkpoints: vec![],
        start: None,
        covariates: Default::default(),
        covariate_changes: vec![],
        observations: None,
        end: q(5.0, "h"),
        samples: vec![],
        administrations: vec![],
        resets: vec![StateReset {
            operation: qspquest_core::ResetOperation::Set,
            target: "central".into(),
            time: q(120.0, "min"),
            value: q(3000.0, "ug"),
            order: 0,
            active_inputs: ActiveInputs::StopTarget,
        }],
        rtol: 1e-10,
        atol: Some(1e-12),
        absolute_tolerances: None,
    };
    let p = compiled
        .regimen_protocol(&request, Default::default())
        .unwrap();
    assert!(matches!(
        p.events[0],
        Event::Reset {
            time: 2.0,
            value: 3.0,
            ..
        }
    ));
    let bound = compiled.bind(&Default::default()).unwrap();
    let rows = bound.simulate_outputs(&p, Default::default()).unwrap();
    assert_eq!(
        rows.iter()
            .find(|r| r.time == 2.0 && r.side == "post")
            .unwrap()
            .values[0],
        1.0
    );
    assert!(compiled
        .regimen_protocol(
            &request,
            qspquest_modeling::Budgets {
                events: 0,
                ..Default::default()
            }
        )
        .is_err());
    request.resets[0].value = q(1.0, "h");
    assert!(compiled
        .regimen_protocol(&request, Default::default())
        .is_err());
    request.resets[0].value = q(1.0, "mg");
    request.resets[0].target = "missing".into();
    assert!(compiled
        .regimen_protocol(&request, Default::default())
        .is_err());
}
fn multiply(value: f64, order: u32) -> Event {
    Event::Reset {
        operation: qspquest_core::ResetOperation::Multiply,
        time: 2.0,
        target: 0,
        value,
        order,
        active_inputs: ActiveInputs::Continue,
    }
}
fn at(rows: &[qspquest_modeling::Sample], time: f64, side: &str) -> f64 {
    rows.iter()
        .find(|r| r.time == time && r.side == side)
        .unwrap()
        .values[0]
}
#[test]
fn multiply_resets_scale_the_analytic_linear_pk_state_in_declared_order() {
    use qspquest_modeling::{linear_pk::LinearPk, simulate_with_budgets, Budgets};
    // One compartment, CL = V = 1: x(t) = 10 exp(-t) after a 10-unit bolus.
    let model = LinearPk::new(1.0, &[1.0], &[], None)
        .unwrap()
        .bind(&[0.0])
        .unwrap();
    let bolus = Event::Bolus {
        time: 0.0,
        target: 0,
        amount: 10.0,
    };
    let run = |events: Vec<Event>| {
        let mut events = events;
        events.insert(0, bolus.clone());
        simulate_with_budgets(&model, &protocol(events), Budgets::default()).unwrap()
    };
    let close = |actual: f64, exact: f64| {
        assert!(
            (actual - exact).abs() <= 1e-12 * exact.abs().max(1.0),
            "{actual} != {exact}"
        )
    };
    for (factor, rows) in [
        (0.5, run(vec![multiply(0.5, 0)])),
        (1.0, run(vec![multiply(1.0, 0)])),
    ] {
        for row in &rows {
            let before = row.time < 2.0 || (row.time == 2.0 && row.side == "pre");
            let scale = if row.time == 0.0 && row.side == "pre" {
                0.0
            } else if before {
                1.0
            } else {
                factor
            };
            close(row.values[0], scale * 10.0 * (-row.time).exp());
        }
        // The factor is applied to the exact pre-reset state.
        assert_eq!(at(&rows, 2.0, "post"), factor * at(&rows, 2.0, "pre"));
    }
    // Order, not record position, decides: set (3) then multiply (0.5) gives
    // 1.5; multiply then set gives 3.
    let set = |order| reset(3.0, order, ActiveInputs::Continue);
    for (events, expected) in [
        (vec![set(0), multiply(0.5, 1)], 1.5),
        (vec![set(1), multiply(0.5, 0)], 3.0),
    ] {
        let rows = run(events);
        assert_eq!(at(&rows, 2.0, "post"), expected);
        close(at(&rows, 5.0, "post"), expected * (-3.0f64).exp());
    }
    // A factor must be nonnegative, and an overflowing product fails at the reset.
    let refused = |factor| {
        simulate_with_budgets(
            &model,
            &protocol(vec![bolus.clone(), multiply(factor, 0)]),
            Budgets::default(),
        )
        .unwrap_err()
    };
    assert_eq!(refused(-0.5).code, qspquest_core::ErrorCode::InvalidInput);
    let overflow = refused(f64::MAX);
    assert_eq!(
        (overflow.code, overflow.time),
        (qspquest_core::ErrorCode::Domain, Some(2.0))
    );
}
/// A constant state that must stay nonnegative within the solve's slack.
struct Floor;
impl Model for Floor {
    fn validate(&self) -> Result<(), Error> {
        Ok(())
    }
    fn initial(&self) -> Vec<f64> {
        vec![-5e-12]
    }
    fn dose_scale(&self, _: usize) -> Option<f64> {
        Some(1.0)
    }
    fn check_integrated_state(&self, _: f64, x: &[f64], tolerances: &[f64]) -> Result<(), Error> {
        if x[0] < -tolerances[0] {
            return Err(Error::new(
                qspquest_core::ErrorCode::Invariant,
                "negative amount",
            ));
        }
        Ok(())
    }
    fn rhs(&self, _: f64, _: &[f64], _: &[f64], out: &mut [f64]) -> Result<(), Error> {
        out[0] = 0.0;
        Ok(())
    }
    fn jac_mul(
        &self,
        _: f64,
        _: &[f64],
        _: &[f64],
        _: &[f64],
        out: &mut [f64],
    ) -> Result<(), Error> {
        out[0] = 0.0;
        Ok(())
    }
}
#[test]
fn multiplied_amounts_keep_integration_slack_and_set_values_do_not() {
    // -5e-12 is accepted within atol = 1e-11, and so is half of it. A factor
    // that moves it beyond the slack fails, as the next integration check
    // would. Setting the same value is checked strictly.
    let mut p = protocol(vec![multiply(0.5, 0)]);
    p.atol = 1e-11;
    assert_eq!(at(&simulate(&Floor, &p).unwrap(), 2.0, "post"), -2.5e-12);
    for events in [
        vec![multiply(4.0, 0)],
        vec![reset(-5e-12, 0, ActiveInputs::Continue)],
    ] {
        p.events = events;
        assert_eq!(
            simulate(&Floor, &p).unwrap_err().code,
            qspquest_core::ErrorCode::Invariant
        );
    }
}
#[test]
fn multiply_reset_scales_forward_sensitivities_by_its_factor() {
    use qspquest_modeling::document::sensitivity::CompiledSensitivityDocument;
    let document: qspquest_core::model::ModelDocument = serde_json::from_str(include_str!(
        "../../../../conformance/models/synthetic-one-compartment.json"
    ))
    .unwrap();
    let compiled = CompiledSensitivityDocument::compile(&document, &["cl".into()]).unwrap();
    let bound = compiled
        .bind(&Default::default(), &Default::default())
        .unwrap();
    let mut p = protocol(vec![
        Event::Bolus {
            time: 0.0,
            target: 0,
            amount: 6.0,
        },
        multiply(0.5, 0),
    ]);
    p.rtol = 1e-12;
    p.atol = 1e-14;
    let rows = bound
        .simulate_outputs(&p, qspquest_modeling::Budgets::default())
        .unwrap();
    // cp = c(t) 6/V exp(-CL t / V), so d cp / d CL = -(t / V) cp with V = 3 L,
    // CL = 0.3 L/h and c = 0.5 after t = 2 h.
    for row in &rows {
        let before = row.time < 2.0 || (row.time == 2.0 && row.side == "pre");
        let factor: f64 = if row.time == 0.0 && row.side == "pre" {
            0.0
        } else if before {
            1.0
        } else {
            0.5
        };
        let cp = factor * 2.0 * (-0.1 * row.time).exp();
        let derivative = -row.time / 3.0 * cp;
        assert!((row.values[0] - cp).abs() < 1e-9, "{row:?}");
        assert!((row.derivatives[0][0] - derivative).abs() < 1e-9, "{row:?}");
    }
    let side = |s: &str| rows.iter().find(|r| r.time == 2.0 && r.side == s).unwrap();
    assert_eq!(
        side("post").derivatives[0][0],
        0.5 * side("pre").derivatives[0][0]
    );
}
#[test]
fn multiply_reset_factors_must_have_unit_one_and_root_events_refuse_them() {
    let source = include_str!("../../../../conformance/models/synthetic-one-compartment.json");
    let compiled = qspquest_modeling::document::CompiledDocument::from_json(source).unwrap();
    let mut request: Request = serde_json::from_value(serde_json::json!({
        "end": {"value": 5, "unit": "h"}, "samples": [], "administrations": [],
        "resets": [{"target": "central", "time": {"value": 2, "unit": "h"},
                    "value": {"value": 0.5, "unit": "1"}, "order": 0,
                    "active_inputs": "continue", "operation": "multiply"}],
        "rtol": 1e-10, "atol": 1e-12
    }))
    .unwrap();
    let p = compiled
        .regimen_protocol(&request, Default::default())
        .unwrap();
    assert!(matches!(
        p.events[0],
        Event::Reset {
            value: 0.5,
            operation: qspquest_core::ResetOperation::Multiply,
            ..
        }
    ));
    for unit in ["%", "mg", "ug/mg", "mg/mg"] {
        request.resets[0].value.unit = unit.into();
        let error = compiled
            .regimen_protocol(&request, Default::default())
            .unwrap_err();
        assert_eq!(error.code, qspquest_core::ErrorCode::Unit, "{unit}");
    }
    let mut model: serde_json::Value = serde_json::from_str(source).unwrap();
    model["root_events"] = serde_json::json!([{
        "name": "halve", "output": "cp", "threshold": {"value": 1, "unit": "mg/L"},
        "direction": "falling",
        "action": {"kind": "reset", "target": "central",
                   "value": {"value": 0.5, "unit": "1"}, "operation": "multiply"}
    }]);
    let error = qspquest_modeling::document::CompiledDocument::from_json(&model.to_string())
        .err()
        .unwrap();
    assert_eq!(error.code, qspquest_core::ErrorCode::Unsupported);
}
#[test]
fn resets_without_operation_keep_their_bytes_and_run_identity() {
    let source = include_str!("../../../../conformance/models/synthetic-one-compartment.json");
    let compiled = qspquest_modeling::document::CompiledDocument::from_json(source).unwrap();
    let identity = |operation: Option<&str>| {
        let mut reset = serde_json::json!({
            "target": "central", "time": {"value": 2, "unit": "h"},
            "value": {"value": 1, "unit": "1"}, "order": 0, "active_inputs": "continue"
        });
        match operation {
            Some("multiply") => reset["operation"] = "multiply".into(),
            Some(operation) => {
                reset["operation"] = operation.into();
                reset["value"]["unit"] = "mg".into();
            }
            None => reset["value"]["unit"] = "mg".into(),
        }
        let mut run: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../conformance/requests/synthetic-one-compartment.json"
        ))
        .unwrap();
        run["regimen"]["resets"] = serde_json::json!([reset]);
        let run: qspquest_core::run::RunRequest = serde_json::from_value(run).unwrap();
        let plan = compiled.plan_run(&run).unwrap();
        (
            serde_json::to_string(&run.regimen.resets[0]).unwrap(),
            plan.prospective_identity.run_request_hash,
        )
    };
    // Bytes and request hash computed by the engine before `operation` existed.
    let before = (
        r#"{"target":"central","time":{"value":2.0,"unit":"h"},"value":{"value":1.0,"unit":"mg"},"order":0,"active_inputs":"continue"}"#.to_string(),
        "sha256:5ec82bd7fa7966882eff8f46580446544503228b496d7f03467b657b63ed996c".to_string(),
    );
    assert_eq!(identity(None), before);
    assert_eq!(identity(Some("set")), before);
    let (bytes, hash) = identity(Some("multiply"));
    assert!(bytes.ends_with(r#""active_inputs":"continue","operation":"multiply"}"#));
    assert_ne!(hash, before.1);
}
#[test]
fn numerical_derivative_with_respect_to_a_multiply_factor_matches_closed_form() {
    use qspquest_modeling::analysis::{execute, NoControl};
    let source = include_str!("../../../../conformance/models/synthetic-one-compartment.json");
    let compiled = qspquest_modeling::document::CompiledDocument::from_json(source).unwrap();
    let mut run: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../conformance/requests/synthetic-one-compartment.json"
    ))
    .unwrap();
    // Observations at 0, 1, 2 (post), 4, 8 and 12 h; the factor 0.5 applies at 3 h.
    run["regimen"]["resets"] = serde_json::json!([{
        "target": "central", "time": {"value": 3, "unit": "h"},
        "value": {"value": 0.5, "unit": "1"}, "order": 0,
        "active_inputs": "continue", "operation": "multiply"
    }]);
    let result = execute(
        Some(&compiled),
        "event_sensitivities",
        &serde_json::json!({
            "run": run,
            "parameters": [{"name": "factor", "initial": 0.5, "lower": 0.1, "upper": 1.0,
                            "unit": "1", "path": ["regimen", "resets", 0, "value"]}],
        }),
        &mut NoControl,
    )
    .unwrap();
    let values = result["derivatives"]["factor"]["cp"]["values"]
        .as_array()
        .unwrap();
    // cp = c 2 exp(-0.1 t) mg/L after the reset, so d cp / d c = 2 exp(-0.1 t).
    for (t, d) in [0.0f64, 1.0, 2.0, 4.0, 8.0, 12.0].iter().zip(values) {
        let analytic = if *t < 3.0 {
            0.0
        } else {
            2.0 * (-0.1 * t).exp()
        };
        assert!(
            (d.as_f64().unwrap() - analytic).abs() < 1e-6,
            "{t}: {d} vs {analytic}"
        );
    }
}
