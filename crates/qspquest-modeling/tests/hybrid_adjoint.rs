use qspquest_core::{
    model::ModelDocument,
    run::{AdjointRequest, RunRequest},
    ErrorCode,
};
use qspquest_modeling::document::{adjoint, CompiledDocument};
use serde_json::{json, Value};

fn q(value: f64, unit: &str) -> Value {
    json!({"value":value,"unit":unit})
}
fn expr(value: f64, unit: &str) -> Value {
    json!({"kind":"quantity","quantity":q(value,unit)})
}
fn symbol(name: &str) -> Value {
    json!({"kind":"symbol","name":name})
}
fn binary(operator: &str, left: Value, right: Value) -> Value {
    json!({"kind":"binary","operator":operator,"arguments":[left,right]})
}
fn request(end: f64, samples: &[f64]) -> Value {
    json!({
        "schema":"qspquest.run/v0.1", "solver":"diffsol_bdf",
        "budgets":{"solver_callbacks":60000,"events":16,"output_values":2000000},
        "regimen":{"end":q(end,"h"),"samples":samples.iter().map(|&t|q(t,"h")).collect::<Vec<_>>(),
                   "administrations":[],"rtol":1e-10,"atol":1e-11}
    })
}
fn parameter(name: &str, default: f64, unit: &str) -> Value {
    json!({"name":name,"default":q(default,unit),"transform":"identity","fixed":false,"description":""})
}
fn base(rhs: Value) -> Value {
    json!({
      "schema":"qspquest.model/v0.1", "model_id":"root_example","description":"","time_unit":"h","parameters":[],
      "states":[{"name":"central","unit":"mg","initial":expr(0.0,"mg"),"rhs":rhs,
                 "dosing":{"amount_unit":"mg","scale":{"kind":"literal","value":1}}}],
      "outputs":[{"name":"amount","unit":"mg","expression":symbol("central")}],
    })
}

#[test]
fn dynamic_root_events_split_intervals_and_fire_once() {
    let mut model = base(expr(1.0, "mg/h"));
    model["root_events"] = json!([
        {"name":"reset","output":"amount","threshold":q(0.4,"mg"),"direction":"rising",
         "action":{"kind":"reset","target":"central","value":q(0.1,"mg")}},
        {"name":"bolus","output":"amount","threshold":q(0.75,"mg"),"direction":"rising",
         "action":{"kind":"bolus","target":"central","amount":q(0.2,"mg")}}
    ]);
    let model = CompiledDocument::from_json(&model.to_string()).unwrap();
    let run: RunRequest = serde_json::from_value(request(1.4, &[0.2, 0.7, 0.9, 1.2])).unwrap();
    let result = model.execute(&run).unwrap();
    let vals = &result.outputs[0].values;
    assert_eq!(result.times.len(), 10);
    let near =
        |actual: f64, exact: f64| assert!((actual - exact).abs() < 1e-8, "{actual} != {exact}");
    near(result.times[2], 0.4);
    near(result.times[3], 0.4);
    near(vals[2], 0.4);
    near(vals[3], 0.1);
    near(result.times[6], 1.05);
    near(vals[6], 0.75);
    near(vals[7], 0.95);
    near(vals[9], 1.3);
    assert_eq!(serde_json::to_value(&result.sides[2]).unwrap(), "pre");
    assert_eq!(serde_json::to_value(&result.sides[3]).unwrap(), "post");
    assert_eq!(
        model.plan_run(&run).unwrap().prospective_identity,
        result.identity
    );

    let mut projected = serde_json::to_value(run.clone()).unwrap();
    projected["regimen"]["samples"] = json!([]);
    projected["regimen"]["observations"] = json!([
        {"time":q(1.2,"h"),"side":"post"},{"time":q(0.2,"h"),"side":"post"}
    ]);
    let projected = model
        .execute(&serde_json::from_value(projected).unwrap())
        .unwrap();
    assert_eq!(projected.times, [1.2, 0.2]);
    near(projected.outputs[0].values[0], 1.1);
    near(projected.outputs[0].values[1], 0.2);

    let mut short_budget = run;
    short_budget.budgets.events = 1;
    assert_eq!(
        model.execute(&short_budget).unwrap_err().code,
        ErrorCode::WorkBudget
    );
}

#[test]
fn scheduled_jumps_fire_guards_that_cross_in_their_direction() {
    // A bolus at 0.2 h moves the amount from 0.2 to 0.8 mg across the 0.5 mg threshold.
    let run = |direction: &str| {
        let mut model = base(expr(1.0, "mg/h"));
        model["root_events"] = json!([{
            "name":"reset","output":"amount","threshold":q(0.5,"mg"),"direction":direction,
            "action":{"kind":"reset","target":"central","value":q(0.0,"mg")}
        }]);
        let model = CompiledDocument::from_json(&model.to_string()).unwrap();
        let mut run = request(1.0, &[0.8]);
        run["regimen"]["administrations"] = json!([
            {"target":"central","time":q(0.2,"h"),"amount":q(0.6,"mg"),"delivery":{"kind":"bolus"},"bioavailability":1.0}
        ]);
        model
            .execute(&serde_json::from_value(run).unwrap())
            .unwrap()
    };
    for direction in ["rising", "either"] {
        let result = run(direction);
        assert_eq!(result.times, [0.0, 0.2, 0.2, 0.8, 1.0]);
        let values = &result.outputs[0].values;
        assert!((values[1] - 0.2).abs() < 1e-8);
        assert!(values[2].abs() < 1e-8, "{direction}: {values:?}");
        assert!((values[4] - 0.8).abs() < 1e-8);
    }
    let result = run("falling");
    assert_eq!(result.times, [0.0, 0.2, 0.2, 0.8, 1.0]);
    assert!((result.outputs[0].values[2] - 0.8).abs() < 1e-8);
    assert!((result.outputs[0].values[4] - 1.6).abs() < 1e-8);
}

#[test]
fn a_later_same_time_reset_does_not_cancel_a_guard_crossing() {
    let mut model = base(expr(1.0, "mg/h"));
    model["root_events"] = json!([{
        "name":"clear","output":"amount","threshold":q(0.4,"mg"),"direction":"rising",
        "action":{"kind":"reset","target":"central","value":q(0.0,"mg")}
    }]);
    let model = CompiledDocument::from_json(&model.to_string()).unwrap();
    let mut run = request(1.0, &[0.2]);
    run["regimen"]["resets"] = json!([
        {"target":"central","time":q(0.1,"h"),"value":q(0.4,"mg"),"order":0,"active_inputs":"continue"},
        {"target":"central","time":q(0.1,"h"),"value":q(0.8,"mg"),"order":1,"active_inputs":"continue"},
        {"target":"central","time":q(0.1,"h"),"value":q(0.2,"mg"),"order":2,"active_inputs":"continue"}
    ]);
    let result = model
        .execute(&serde_json::from_value(run).unwrap())
        .unwrap();
    assert_eq!(result.times, [0.0, 0.1, 0.1, 0.2, 1.0]);
    assert!(result.outputs[0].values[2].abs() < 1e-12);
    assert!((result.outputs[0].values[4] - 0.9).abs() < 1e-8);
}

#[test]
fn covariate_steps_fire_guards_from_their_left_limit() {
    // The readout adds a step covariate to a constant 0.2 mg state; a step to 1 mg
    // crosses the 0.6 mg threshold. A value applied at the run start does not.
    let run = |change_time: f64| {
        let mut model = base(expr(0.0, "mg/h"));
        model["states"][0]["initial"] = expr(0.2, "mg");
        model["covariates"] = json!([
            {"name":"level","unit":"mg","interpolation":"step","default":q(0.0,"mg")}
        ]);
        model["outputs"][0]["expression"] = binary("add", symbol("central"), symbol("level"));
        model["root_events"] = json!([{
            "name":"clear","output":"amount","threshold":q(0.6,"mg"),"direction":"rising",
            "action":{"kind":"reset","target":"central","value":q(0.0,"mg")}
        }]);
        let model = CompiledDocument::from_json(&model.to_string()).unwrap();
        let mut run = request(1.0, &[]);
        run["regimen"]["covariate_changes"] =
            json!([{"name":"level","time":q(change_time,"h"),"value":q(1.0,"mg")}]);
        model
            .execute(&serde_json::from_value(run).unwrap())
            .unwrap()
    };
    let stepped = run(0.5);
    assert_eq!(stepped.times, [0.0, 0.5, 0.5, 1.0]);
    let values = &stepped.outputs[0].values;
    assert!((values[1] - 0.2).abs() < 1e-12, "{values:?}");
    assert!((values[2] - 1.0).abs() < 1e-12, "{values:?}");
    assert!((values[3] - 1.0).abs() < 1e-12, "{values:?}");

    let started = run(0.0);
    assert!((started.outputs[0].values.last().unwrap() - 1.2).abs() < 1e-12);
}

#[test]
fn a_root_action_at_a_boundary_can_fire_further_guards() {
    let model_with = |second_threshold: f64, second_action: Value| {
        let mut model = base(expr(1.0, "mg/h"));
        model["root_events"] = json!([
            {"name":"boost","output":"amount","threshold":q(0.5,"mg"),"direction":"rising",
             "action":{"kind":"bolus","target":"central","amount":q(1.0,"mg")}},
            {"name":"clear","output":"amount","threshold":q(second_threshold,"mg"),"direction":"rising",
             "action":second_action}
        ]);
        CompiledDocument::from_json(&model.to_string()).unwrap()
    };
    let mut run = request(1.0, &[]);
    run["regimen"]["administrations"] = json!([
        {"target":"central","time":q(0.2,"h"),"amount":q(0.6,"mg"),"delivery":{"kind":"bolus"},"bioavailability":1.0}
    ]);
    let run: RunRequest = serde_json::from_value(run).unwrap();
    // The dose moves the amount from 0.2 to 0.8 mg, firing "boost" (to 1.8 mg),
    // which then moves it across 1.2 mg and fires "clear".
    let reset = json!({"kind":"reset","target":"central","value":q(0.0,"mg")});
    let result = model_with(1.2, reset.clone()).execute(&run).unwrap();
    assert_eq!(result.times, [0.0, 0.2, 0.2, 1.0]);
    assert!(result.outputs[0].values[2].abs() < 1e-12);
    assert!((result.outputs[0].values[3] - 0.8).abs() < 1e-8);

    // A dose that moves the amount across both thresholds at once is rejected.
    let error = model_with(0.7, reset).execute(&run).unwrap_err();
    assert!(error.message.contains("cross at once"), "{error:?}");
}

#[test]
fn continuous_crossings_against_the_declared_direction_leave_the_guard_armed() {
    // d(central)/dt = time - 0.5 h gives central = 0.2 - 0.5 t + t^2/2 (mg, t in h),
    // which falls through 0.1 mg at t = (1 - sqrt(0.2))/2 and rises back at (1 + sqrt(0.2))/2.
    let slope = binary(
        "multiply",
        binary(
            "subtract",
            binary("divide", symbol("time"), expr(1.0, "h")),
            expr(0.5, "1"),
        ),
        expr(1.0, "mg/h"),
    );
    let falling_time = (1.0 - 0.2_f64.sqrt()) / 2.0;
    let rising_time = (1.0 + 0.2_f64.sqrt()) / 2.0;
    let exact = |time: f64, fired_at: f64| {
        if time <= fired_at {
            0.2 - 0.5 * time + 0.5 * time * time
        } else {
            1.0 + (0.5 * time * time - 0.5 * time) + 0.1
        }
    };
    for (direction, fired_at) in [
        ("rising", rising_time),
        ("falling", falling_time),
        ("either", falling_time),
    ] {
        let mut model = base(slope.clone());
        model["states"][0]["initial"] = expr(0.2, "mg");
        model["root_events"] = json!([{
            "name":"refill","output":"amount","threshold":q(0.1,"mg"),"direction":direction,
            "action":{"kind":"reset","target":"central","value":q(1.0,"mg")}
        }]);
        let model = CompiledDocument::from_json(&model.to_string()).unwrap();
        let samples = [0.1, 0.3, 0.5, 0.7, 0.9];
        let run: RunRequest = serde_json::from_value(request(1.0, &samples)).unwrap();
        let result = model.execute(&run).unwrap();
        let root_rows: Vec<_> = result
            .times
            .iter()
            .enumerate()
            .filter(|(_, time)| !samples.contains(time) && **time != 0.0 && **time != 1.0)
            .collect();
        assert_eq!(root_rows.len(), 2, "{direction}: {:?}", result.times);
        assert!((root_rows[0].1 - fired_at).abs() < 1e-8, "{direction}");
        for (time, value) in result.times.iter().zip(&result.outputs[0].values) {
            if (*time - fired_at).abs() > 1e-8 {
                assert!(
                    (value - exact(*time, fired_at)).abs() < 1e-7,
                    "{direction} at {time}: {value} != {}",
                    exact(*time, fired_at)
                );
            }
        }
    }
}

#[test]
fn root_acceptance_does_not_depend_on_the_readout_unit() {
    // A readout that steps across the threshold inside an interval is not a continuous
    // crossing, whatever the unit of the readout.
    for (unit, step) in [("mg", 2e-9), ("ng", 2.0)] {
        let mut model = base(expr(0.0, "mg/h"));
        model["outputs"] = json!([{"name":"signal","unit":unit,"expression":{
        "kind":"conditional","arguments":[
            {"kind":"compare","operator":"gt","arguments":[symbol("time"),expr(0.5,"h")]},
            expr(step, unit), expr(0.0, unit)
        ]}}]);
        model["root_events"] = json!([{
            "name":"step","output":"signal","threshold":q(step / 2.0, unit),"direction":"rising",
            "action":{"kind":"reset","target":"central","value":q(1.0,"mg")}
        }]);
        let model = CompiledDocument::from_json(&model.to_string()).unwrap();
        let run: RunRequest = serde_json::from_value(request(1.0, &[])).unwrap();
        let error = model.execute(&run).unwrap_err();
        assert!(
            error.message.contains("cross continuously"),
            "{unit}: {error:?}"
        );
    }
}

#[test]
fn root_events_reject_features_derived_from_scheduled_doses() {
    let root = json!([{
        "name":"rescue","output":"amount","threshold":q(0.5,"mg"),"direction":"falling",
        "action":{"kind":"bolus","target":"central","amount":q(1.0,"mg")}
    }]);
    let mut history = base(expr(-1.0, "mg/h"));
    history["root_events"] = root.clone();
    history["dose_history"] = json!([
        {"name":"seen","target":"central","quantity":"has_dose","simultaneous":"first"}
    ]);
    let error = CompiledDocument::from_json(&history.to_string()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("dose_history"), "{error:?}");

    let mut lagged = base(expr(-1.0, "mg/h"));
    lagged["root_events"] = root;
    lagged["states"][0]["dosing"]["lag"] = expr(0.1, "h");
    let error = CompiledDocument::from_json(&lagged.to_string()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("dosing.lag"), "{error:?}");
}

fn decay() -> Value {
    let mut model = base(binary(
        "multiply",
        expr(-1.0, "1"),
        binary("multiply", symbol("k"), symbol("central")),
    ));
    model["parameters"] = json!([
        parameter("k", 0.4, "1/h"),
        parameter("initial", 2.0, "mg"),
        parameter("volume", 3.0, "L")
    ]);
    model["states"][0]["initial"] = json!({"kind":"expression","expression":symbol("initial")});
    model["outputs"].as_array_mut().unwrap().push(json!({
        "name":"concentration","unit":"mg/L","expression":binary("divide",symbol("central"),symbol("volume"))
    }));
    model
}

#[test]
fn adjoint_matches_sampled_objective_with_initial_and_direct_parameter_dependence() {
    let model: ModelDocument = serde_json::from_value(decay()).unwrap();
    let request: AdjointRequest = serde_json::from_value(json!({
        "schema":"qspquest.adjoint/v0.1","run":request(2.0,&[]),
        "with_respect_to":["volume","k","initial"],"objective_unit":"mg.h/L",
        "terms":[
            {"output":"concentration","time":q(2.0,"h"),"weight":q(0.5,"h")},
            {"output":"concentration","time":q(0.0,"h"),"weight":q(1.0,"h")},
            {"output":"concentration","time":q(1.0,"h"),"weight":q(0.25,"h")}
        ]
    }))
    .unwrap();
    let result = adjoint::execute(&model, &request).unwrap();
    let exact_e = 1.0 + 0.25 * (-0.4_f64).exp() + 0.5 * (-0.8_f64).exp();
    let exact_k = -(0.25 * (-0.4_f64).exp() + (-0.8_f64).exp()) * 2.0 / 3.0;
    assert!((result.objective.value - exact_e * 2.0 / 3.0).abs() < 1e-8);
    for (output, expected) in
        result
            .gradient
            .iter()
            .zip([-2.0 * exact_e / 9.0, exact_k, exact_e / 3.0])
    {
        assert!(
            (output.derivative.value - expected).abs() < 2e-7,
            "{}: {} != {expected}",
            output.parameter,
            output.derivative.value
        );
    }
    assert_eq!(result.identity.algorithm, "bdf_sampled_adjoint");
    let mut correlated = request.clone();
    correlated.run.request_id = Some("correlation-only".into());
    correlated
        .run
        .parameters
        .insert("k".into(), serde_json::from_value(q(0.4, "1/h")).unwrap());
    assert_eq!(
        adjoint::execute(&model, &correlated).unwrap().identity,
        result.identity
    );
    let mut constant_initial = request;
    constant_initial.run.initial_states.insert(
        "central".into(),
        serde_json::from_value(q(3.0, "mg")).unwrap(),
    );
    let result = adjoint::execute(&model, &constant_initial).unwrap();
    assert_eq!(result.gradient[2].derivative.value, 0.0);
}

#[test]
fn adjoint_rejects_multiply_resets() {
    let model: ModelDocument = serde_json::from_value(decay()).unwrap();
    let mut run = request(2.0, &[]);
    run["regimen"]["resets"] = json!([{
        "time":q(1.0,"h"),"target":"central","operation":"multiply","value":q(0.5,"1"),
        "order":0,"active_inputs":"continue"
    }]);
    let request: AdjointRequest = serde_json::from_value(json!({
        "schema":"qspquest.adjoint/v0.1","run":run,
        "with_respect_to":["k"],"objective_unit":"mg.h/L",
        "terms":[{"output":"concentration","time":q(2.0,"h"),"weight":q(1.0,"h")}]
    }))
    .unwrap();
    let error = adjoint::execute(&model, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("without state jumps"));
}

#[test]
fn adjoint_rejects_implicit_linear_pk_invariants() {
    let mut model = base(expr(0.0, "mg/h"));
    model["states"] = json!([]);
    model["parameters"] = json!([parameter("cl", 0.4, "L/h"), parameter("v", 1.0, "L")]);
    model["linear_pk"] = json!({
        "amount_unit":"mg", "clearance":"cl",
        "exchange_clearances":[],
        "compartments":[{"state":"central","volume":"v","initial":expr(1.0,"mg")}]
    });
    let model: ModelDocument = serde_json::from_value(model).unwrap();
    let mut run = request(1.0, &[]);
    run["initial_states"] = json!({"central":q(-2.0,"mg")});
    let request: AdjointRequest = serde_json::from_value(json!({
        "schema":"qspquest.adjoint/v0.1","run":run,
        "with_respect_to":["cl"],"objective_unit":"mg.h",
        "terms":[{"output":"amount","time":q(1.0,"h"),"weight":q(1.0,"h")}]
    }))
    .unwrap();
    let primal = CompiledDocument::compile(&model).unwrap();
    assert_eq!(
        primal.execute(&request.run).unwrap_err().code,
        ErrorCode::Invariant
    );
    let error = adjoint::execute(&model, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message.contains("trajectory invariants"));
}

#[test]
fn adjoint_matches_a_discrete_diffusion_mode() {
    use std::f64::consts::PI;
    let cells = 24;
    let initial = binary(
        "add",
        expr(1.0, "mg/m3"),
        binary(
            "multiply",
            expr(0.25, "mg/m3"),
            json!({"kind":"call","name":"cos","arguments":[
                binary("multiply",expr(PI,"1/m"),symbol("position"))
            ]}),
        ),
    );
    let mut diffusivity = parameter("diffusivity", 0.2, "m2/h");
    diffusivity["bounds"] = json!([q(0.0, "m2/h"), q(1.0, "m2/h")]);
    let model: ModelDocument = serde_json::from_value(json!({
        "schema":"qspquest.model/v0.1", "model_id":"diffusing_mode",
        "description":"", "time_unit":"h", "states":[], "outputs":[],
        "parameters":[diffusivity],
        "spatial":{
            "axis":{"name":"position","lower":q(0.0,"m"),"upper":q(1.0,"m"),
                    "cells":cells,"geometry":{"kind":"planar","cross_section":q(1.0,"m2")}},
            "fields":[{"name":"solute","unit":"mg/m3","initial":initial,
                "reaction":expr(0.0,"mg/(m3.h)"),
                "diffusivity":{"kind":"parameter","name":"diffusivity"},
                "sample":true,"total_unit":"mg"}]
        }
    }))
    .unwrap();
    let mut run = request(0.8, &[]);
    run["budgets"]["output_values"] = json!(1_000_000);
    let request: AdjointRequest = serde_json::from_value(json!({
        "schema":"qspquest.adjoint/v0.1","run":run,
        "with_respect_to":["diffusivity"],"objective_unit":"mg/m3",
        "terms":[
            {"output":"solute_cell_0","time":q(0.4,"h"),"weight":q(1.0,"1")},
            {"output":"solute_cell_0","time":q(0.8,"h"),"weight":q(0.5,"1")}
        ]
    }))
    .unwrap();
    let result = adjoint::execute(&model, &request).unwrap();
    let phase = PI / (2.0 * cells as f64);
    let eigenvalue = 4.0 * (cells as f64 * phase.sin()).powi(2);
    let amplitude = 0.25 * phase.cos();
    let exact = |time: f64| amplitude * (-eigenvalue * 0.2 * time).exp();
    let expected = -0.4 * eigenvalue * (exact(0.4) + exact(0.8));
    assert!((result.objective.value - (1.5 + exact(0.4) + 0.5 * exact(0.8))).abs() < 3e-8);
    assert!(
        (result.gradient[0].derivative.value - expected).abs() < 2e-7,
        "{:?} != {expected}",
        result.gradient
    );
}

#[test]
fn falling_roots_fire_and_coincident_active_guards_are_rejected() {
    let mut model = base(expr(-1.0, "mg/h"));
    model["states"][0]["initial"] = expr(1.0, "mg");
    model["root_events"] = json!([{
        "name":"reset","output":"amount","threshold":q(0.5,"mg"),"direction":"falling",
        "action":{"kind":"reset","target":"central","value":q(1.0,"mg")}
    }]);
    let run: RunRequest = serde_json::from_value(request(1.2, &[])).unwrap();
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let result = compiled.execute(&run).unwrap();
    assert_eq!(result.times.len(), 4);
    assert!((result.times[1] - 0.5).abs() < 1e-8);
    assert!((result.outputs[0].values[3] - 0.3).abs() < 1e-8);

    model["outputs"].as_array_mut().unwrap().push(json!({
        "name":"alias","unit":"mg","expression":symbol("central")
    }));
    let mut second = model["root_events"][0].clone();
    second["name"] = json!("second");
    second["output"] = json!("alias");
    model["root_events"].as_array_mut().unwrap().push(second);
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    assert!(compiled
        .execute(&run)
        .unwrap_err()
        .message
        .contains("separated in time"));

    model["outputs"][1]["expression"] = expr(0.5 + 1e-11, "mg");
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    assert_eq!(compiled.execute(&run).unwrap().times, result.times);
}

#[test]
fn adjoint_propagates_through_one_way_exchange_with_scaled_states() {
    let mut model = base(binary(
        "multiply",
        expr(-1.0, "1"),
        binary("multiply", symbol("k"), symbol("central")),
    ));
    model["states"][0]["initial"] = json!({"kind":"expression","expression":symbol("initial")});
    model["states"].as_array_mut().unwrap().push(json!({
        "name":"receiver","unit":"g","initial":expr(0.0,"g"),
        "rhs":binary("multiply",symbol("k"),symbol("central"))
    }));
    model["parameters"] = json!([parameter("k", 0.4, "1/h"), parameter("initial", 1e9, "mg")]);
    model["outputs"] = json!([{"name":"received","unit":"g","expression":symbol("receiver")}]);
    let model: ModelDocument = serde_json::from_value(model).unwrap();
    let mut run = request(2.0, &[]);
    run["regimen"]["atol"] = json!(0.01);
    run["regimen"]["rtol"] = json!(1e-12);
    let request: AdjointRequest = serde_json::from_value(json!({
        "schema":"qspquest.adjoint/v0.1","run":run,
        "with_respect_to":["k","initial"],"objective_unit":"g",
        "adjoint_atol":1e-12,"gradient_atol":1e-11,
        "terms":[{"output":"received","time":q(2.0,"h"),"weight":q(1.0,"1")}]
    }))
    .unwrap();
    let result = adjoint::execute(&model, &request).unwrap();
    let fraction = 1.0 - (-0.8_f64).exp();
    assert!((result.objective.value / 1e6 - fraction).abs() < 2e-8);
    assert!(
        (result.gradient[0].derivative.value / 2e6 - (-0.8_f64).exp()).abs() < 2e-8,
        "{:?}",
        result.gradient
    );
    assert!((result.gradient[1].derivative.value * 1e3 - fraction).abs() < 2e-8);

    // Differentiate only the initial state so the adjoint tolerance controls
    // the reverse solve independently of the integrated gradient tolerance.
    let mut scaled = request;
    scaled.with_respect_to = vec!["initial".into()];
    scaled.adjoint_atol = Some(1e-8);
    let weight = 1e8;
    scaled.terms[0].weight.value = weight;
    let result = adjoint::execute(&model, &scaled).unwrap();
    let normalized = result.gradient[0].derivative.value * 1e3 / weight;
    assert!((normalized - fraction).abs() < 2e-8, "{normalized} != {fraction}");
}

#[test]
fn adjoint_replays_checkpoints_for_an_explicit_time_drive() {
    let omega_t = json!({"kind":"call","name":"cos","arguments":[
        binary("multiply",expr(90.0,"1/h"),symbol("time"))
    ]});
    let mut model = base(binary(
        "multiply",
        expr(90.0, "1/h"),
        binary("multiply", symbol("drive"), omega_t),
    ));
    model["parameters"] = json!([parameter("drive", 2.0, "mg")]);
    model["states"].as_array_mut().unwrap().push(json!({
        "name":"receiver","unit":"mg","initial":expr(0.0,"mg"),
        "rhs":binary("multiply",expr(90.0,"1/h"),symbol("central"))
    }));
    model["outputs"] = json!([{"name":"received","unit":"mg","expression":symbol("receiver")}]);
    let model: ModelDocument = serde_json::from_value(model).unwrap();
    let mut run = request(1.0, &[]);
    run["budgets"]["solver_callbacks"] = json!(200_000);
    run["regimen"]["rtol"] = json!(1e-11);
    run["regimen"]["atol"] = json!(1e-12);
    let mut request: AdjointRequest = serde_json::from_value(json!({
        "schema":"qspquest.adjoint/v0.1","run":run,
        "with_respect_to":["drive"],"objective_unit":"mg",
        "terms":[{"output":"received","time":q(1.0,"h"),"weight":q(1.0,"1")}]
    }))
    .unwrap();
    let result = adjoint::execute(&model, &request).unwrap();
    let expected = 1.0 - 90.0_f64.cos();
    assert!((result.objective.value - 2.0 * expected).abs() < 2e-7);
    assert!(
        (result.gradient[0].derivative.value - expected).abs() < 2e-7,
        "{:?} != {expected}",
        result.gradient
    );

    request.run.regimen.start = Some(serde_json::from_value(q(-1e16, "h")).unwrap());
    let mut early = request.terms[0].clone();
    early.time.value = 0.0;
    request.terms.push(early);
    assert!(adjoint::execute(&model, &request)
        .unwrap_err()
        .message
        .contains("elapsed-time clock"));
}

#[test]
fn an_exact_root_at_a_scheduled_boundary_reuses_its_event_sides() {
    let mut model = base(expr(1.0, "mg/h"));
    model["outputs"].as_array_mut().unwrap().push(json!({
        "name":"clock","unit":"h","expression":symbol("time")
    }));
    model["root_events"] = json!([{
        "name":"intervene","output":"clock","threshold":q(1.0,"h"),"direction":"rising",
        "action":{"kind":"reset","target":"central","value":q(0.5,"mg")}
    }]);
    let model = CompiledDocument::from_json(&model.to_string()).unwrap();
    let mut run = request(2.0, &[1.0]);
    run["regimen"]["resets"] = json!([
        {"target":"central","time":q(1.0,"h"),"value":q(0.2,"mg"),"order":0,"active_inputs":"continue"}
    ]);
    run["regimen"]["administrations"] = json!([
        {"target":"central","time":q(1.0,"h"),"amount":q(0.4,"mg"),
         "delivery":{"kind":"bolus"},"bioavailability":1.0}
    ]);
    let result = model
        .execute(&serde_json::from_value(run).unwrap())
        .unwrap();
    assert_eq!(result.times, [0., 1., 1., 2.]);
    assert!((result.outputs[0].values[1] - 1.0).abs() < 1e-8);
    assert!((result.outputs[0].values[2] - 0.9).abs() < 1e-8);
    assert!((result.outputs[0].values[3] - 1.9).abs() < 1e-8);
}
