use qspquest_core::{model::ModelDocument, run::RunRequest};
use qspquest_modeling::document::CompiledDocument;
use serde_json::{json, Value};
use std::f64::consts::PI;

fn q(value: f64, unit: &str) -> Value {
    json!({"value": value, "unit": unit})
}

fn expr(value: f64, unit: &str) -> Value {
    json!({"kind":"quantity", "quantity": q(value, unit)})
}

fn base(cells: usize, lower: f64, upper: f64, geometry: Value) -> Value {
    json!({
        "schema": "qspquest.model/v0.1", "model_id": "diffusion",
        "description": "", "time_unit": "h", "parameters": [], "states": [], "outputs": [],
        "spatial": {
            "axis": {"name":"position", "lower":q(lower,"m"), "upper":q(upper,"m"),
                     "cells":cells,"geometry":geometry},
            "fields": [{
                "name":"solute", "unit":"mg/m3",
                "initial":expr(0.0,"mg/m3"), "reaction":expr(0.0,"mg/(m3.h)"),
                "diffusivity":expr(0.2,"m2/h"), "sample":true, "total_unit":"mg"
            }]
        }
    })
}

fn planar(cells: usize) -> Value {
    base(
        cells,
        0.0,
        1.0,
        json!({"kind":"planar","cross_section":q(1.0,"m2")}),
    )
}

fn request(times: &[(f64, &str)]) -> Value {
    json!({
        "schema":"qspquest.run/v0.1", "solver":"diffsol_bdf",
        "budgets": {"solver_callbacks":1000000, "events":100, "output_values":100000},
        "regimen":{
            "end":q(times.iter().map(|(t,_)| *t).fold(0.0, f64::max),"h"),
            "samples":[],
            "administrations":[],
            "observations":times.iter().map(|(t,side)| json!({"time":q(*t,"h"),"side":side})).collect::<Vec<_>>(),
            "rtol":1e-10, "atol":1e-12
        }
    })
}

#[test]
fn planar_neumann_mode_converges_and_conserves_mass() {
    let mut errors = Vec::new();
    let mut identities = Vec::new();
    let run: RunRequest = serde_json::from_value(request(&[(0.0, "post"), (0.4, "post")])).unwrap();
    for count in [8, 16, 32] {
        let mut model = planar(count);
        let phase = PI / (2.0 * count as f64);
        let scale = 0.25 * phase.sin() / phase;
        model["spatial"]["fields"][0]["initial"] = json!({
            "kind":"binary","operator":"add","arguments":[expr(1.0,"mg/m3"),
              {"kind":"binary","operator":"multiply","arguments":[expr(scale,"mg/m3"),
                {"kind":"call","name":"cos","arguments":[{"kind":"binary","operator":"multiply",
                   "arguments":[expr(PI,"1/m"),{"kind":"symbol","name":"position"}]}]}]}]
        });
        let document: ModelDocument = serde_json::from_value(model).unwrap();
        let compiled = CompiledDocument::compile(&document).unwrap();
        let layout = compiled.spatial_layout().unwrap();
        let result = compiled.execute(&run).unwrap();
        assert_eq!(
            compiled.plan_run(&run).unwrap().prospective_identity,
            result.identity
        );
        identities.push(result.identity.model_content_hash);
        assert_eq!(layout.fields[0].columns.len(), count);
        assert_eq!(layout.faces.len(), count + 1);
        let error = result.outputs[..count]
            .iter()
            .zip(&layout.centers)
            .map(|(column, x)| {
                let exact = 1.0 + scale * (-0.2 * PI * PI * 0.4).exp() * (PI * x).cos();
                (column.values[1] - exact).abs()
            })
            .fold(0.0, f64::max);
        errors.push(error);
        for amount in &result.outputs[count].values {
            assert!((amount - 1.0).abs() < 1e-9, "{amount}");
        }
    }
    assert!(identities.windows(2).all(|pair| pair[0] != pair[1]));
    assert!(errors.windows(2).all(|w| w[0] / w[1] > 3.7), "{errors:?}");
}

#[test]
fn cylindrical_held_boundaries_converge_to_the_logarithmic_profile() {
    let mut errors = Vec::new();
    let run: RunRequest = serde_json::from_value(request(&[(20.0, "post")])).unwrap();
    for count in [8, 16, 32] {
        let mut model = base(
            count,
            1.0,
            2.0,
            json!({"kind":"cylindrical","axial_length":q(2.0,"m")}),
        );
        model["spatial"]["fields"][0]["lower"] =
            json!({"kind":"fixed_concentration","concentration":expr(2.0,"mg/m3")});
        model["spatial"]["fields"][0]["upper"] =
            json!({"kind":"fixed_concentration","concentration":expr(1.0,"mg/m3")});
        model["outputs"] = json!([
            {"name":"left_rate","unit":"mg/h","expression":{"kind":"symbol","name":"solute_face_0"}},
            {"name":"right_rate","unit":"mg/h","expression":{"kind":"symbol","name":format!("solute_face_{count}")}}
        ]);
        let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
        let result = compiled.execute(&run).unwrap();
        let flux = 0.8 * PI / 2.0_f64.ln();
        assert!(result.outputs[0].values[0] > 0.0);
        assert!((result.outputs[0].values[0] - result.outputs[1].values[0]).abs() < 1e-7);
        assert!((result.outputs[0].values[0] - flux).abs() < 0.03);
        let layout = compiled.spatial_layout().unwrap();
        let antiderivative = |r: f64| r.powi(2) * (r.ln() - 0.5) / 2.0;
        let error = result.outputs[2..2 + count]
            .iter()
            .zip(layout.faces.windows(2))
            .map(|(column, edges)| {
                let [lo, hi] = [edges[0], edges[1]];
                let exact = 2.0
                    - 2.0 * (antiderivative(hi) - antiderivative(lo))
                        / ((hi * hi - lo * lo) * 2.0_f64.ln());
                (column.values[0] - exact).abs()
            })
            .fold(0.0, f64::max);
        errors.push(error);
    }
    assert!(errors.windows(2).all(|w| w[0] / w[1] > 3.5), "{errors:?}");
}

#[test]
fn solid_sphere_no_flux_mode_converges_through_the_origin() {
    // c = 1 + A sin(k r)/(k r) exp(-D k^2 t) solves radial diffusion in a sphere of
    // radius 1 m with no flux at r = 1 m when tan(k) = k; the first root is used.
    let k = 4.493_409_457_909_064_f64;
    let diffusivity = 0.2;
    let amplitude = 0.5;
    let time = 0.2;
    let run: RunRequest = serde_json::from_value(request(&[(time, "post")])).unwrap();
    let mut errors = Vec::new();
    for count in [8, 16, 32] {
        let mut model = base(count, 0.0, 1.0, json!({"kind":"spherical"}));
        let kr = json!({"kind":"binary","operator":"multiply","arguments":[
            expr(k,"1/m"),{"kind":"symbol","name":"position"}]});
        model["spatial"]["fields"][0]["initial"] = json!({
            "kind":"binary","operator":"add","arguments":[expr(1.0,"mg/m3"),
              {"kind":"binary","operator":"multiply","arguments":[expr(amplitude,"mg/m3"),
                {"kind":"binary","operator":"divide","arguments":[
                  {"kind":"call","name":"sin","arguments":[kr.clone()]}, kr]}]}]
        });
        let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
        let result = compiled.execute(&run).unwrap();
        let layout = compiled.spatial_layout().unwrap();
        assert_eq!(layout.faces[0], 0.0);
        let decay = (-diffusivity * k * k * time).exp();
        let error = result.outputs[..count]
            .iter()
            .zip(&layout.centers)
            .map(|(column, r)| {
                let exact = 1.0 + amplitude * (k * r).sin() / (k * r) * decay;
                (column.values[0] - exact).abs()
            })
            .fold(0.0, f64::max);
        errors.push(error);
        // No flux at either end conserves the volume integral of the field.
        let volume = 4.0 * PI / 3.0;
        let initial: f64 = layout
            .faces
            .windows(2)
            .zip(&layout.centers)
            .map(|(edges, r)| {
                let shell = 4.0 * PI / 3.0 * (edges[1].powi(3) - edges[0].powi(3));
                shell * (1.0 + amplitude * (k * r).sin() / (k * r))
            })
            .sum();
        let total = result.outputs[count].values[0];
        assert!((total - initial).abs() < 1e-9 * volume, "{total} {initial}");
    }
    assert!(errors.windows(2).all(|w| w[0] / w[1] > 3.5), "{errors:?}");

    let mut held = base(8, 0.0, 1.0, json!({"kind":"spherical"}));
    held["spatial"]["fields"][0]["lower"] =
        json!({"kind":"fixed_concentration","concentration":expr(1.0,"mg/m3")});
    let error = CompiledDocument::from_json(&held.to_string()).unwrap_err();
    assert!(
        error.message.contains("no_flux lower boundary"),
        "{error:?}"
    );
}

#[test]
fn radial_axes_combine_only_with_categorical_axes() {
    let radial = json!({"kind":"continuous","axis":{
        "name":"radius","cells":4,"lower":q(0.0,"m"),"upper":q(1.0,"m"),
        "geometry":{"kind":"cylindrical","axial_length":q(1.0,"m")}
    }});
    let model = tensor(vec![radial, cartesian("x", 4, "m")], "mg/m3");
    let error = CompiledDocument::from_json(&model.to_string()).unwrap_err();
    assert!(error.message.contains("cartesian geometry"), "{error:?}");
}

#[test]
fn robin_boundary_reuses_scalar_bolus_sides_and_half_cell_resistance() {
    let mut model = planar(1);
    model["states"] = json!([{
        "name":"external","unit":"mg/m3",
        "initial":{"kind":"quantity","quantity":q(0.0,"mg/m3")},
        "rhs":expr(0.0,"mg/(m3.h)"),
        "dosing":{"amount_unit":"mg/m3","scale":{"kind":"literal","value":1.0}}
    }]);
    model["outputs"] = json!([
        {"name":"boundary_flux","unit":"mg/h","expression":{"kind":"symbol","name":"solute_face_0"}}
    ]);
    model["spatial"]["fields"][0]["diffusivity"] = expr(2.0, "m2/h");
    model["spatial"]["fields"][0]["lower"] = json!({
        "kind":"robin","concentration":{"kind":"symbol","name":"external"},
        "permeability":expr(3.0,"m/h")
    });
    let mut run = request(&[(0.0, "pre"), (0.0, "post"), (1.0, "post")]);
    run["regimen"]["administrations"] = json!([
        {"target":"external","time":q(0.0,"h"),"amount":q(1.0,"mg/m3"),"delivery":{"kind":"bolus"},"bioavailability":1.0}
    ]);
    let run = serde_json::from_value(run).unwrap();
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let output = compiled.execute(&run).unwrap().outputs;
    let rate = 12.0 / 7.0;
    assert!((output[0].values[1] - rate).abs() < 1e-12);
    assert_eq!(output[0].values[0], 0.0);
    assert!((output[1].values[2] - (1.0 - (-rate).exp())).abs() < 1e-8);
    model["spatial"]["fields"][0]["diffusivity"] = expr(0.0, "m2/h");
    model["spatial"]["fields"][0]["lower"]["permeability"] = expr(0.0, "m/h");
    let sealed = CompiledDocument::from_json(&model.to_string()).unwrap();
    let sealed = sealed.execute(&run).unwrap();
    assert_eq!(sealed.outputs[0].values[2], 0.0);
    assert_eq!(sealed.outputs[2].values[2], 0.0);
}

#[test]
fn rejects_bad_spatial_input_and_unknown_field_dose() {
    let mut model = planar(1);
    model["spatial"]["fields"][0]["diffusivity"] = expr(-1.0, "m2/h");
    assert!(CompiledDocument::from_json(&model.to_string())
        .unwrap_err()
        .message
        .contains("nonnegative"));
    model["spatial"]["fields"][0]["diffusivity"] = expr(0.2, "mg/h");
    assert!(CompiledDocument::from_json(&model.to_string()).is_err());
    model["spatial"]["fields"][0]["diffusivity"] = expr(0.2, "m2/h");
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let mut run = request(&[(1.0, "post")]);
    run["regimen"]["administrations"] = json!([
        {"target":"solute_cell_0","time":q(0.0,"h"),"amount":q(1.0,"mg"),"delivery":{"kind":"bolus"},"bioavailability":1.0}
    ]);
    let run = serde_json::from_value(run).unwrap();
    assert!(compiled.execute(&run).is_err());
    model["spatial"]["axis"]["upper"] = q(0.0, "m");
    assert!(CompiledDocument::from_json(&model.to_string())
        .unwrap_err()
        .message
        .contains("increasing"));
}

#[test]
fn nonnegative_transport_parameters_are_checked_on_rebinding() {
    let mut model = planar(2);
    model["parameters"] = json!([{
        "name":"diffusivity","default":q(0.2,"m2/h"),
        "bounds":[q(0.0,"m2/h"),q(1.0,"m2/h")],
        "transform":"identity","fixed":false,"description":""
    }]);
    model["spatial"]["fields"][0]["diffusivity"] = json!({"kind":"parameter","name":"diffusivity"});
    model["spatial"]["fields"][0]["upper"] =
        json!({"kind":"fixed_concentration","concentration":expr(1.0,"mg/m3")});
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let mut run = request(&[(1.0, "post")]);
    run["parameters"] = json!({"diffusivity":q(-0.1,"m2/h")});
    let bad = serde_json::from_value(run.clone()).unwrap();
    assert!(compiled.plan_run(&bad).is_err());
    run["parameters"] = json!({"diffusivity":q(0.0,"m2/h")});
    let sealed = serde_json::from_value(run).unwrap();
    assert_eq!(compiled.execute(&sealed).unwrap().outputs[2].values[0], 0.0);
    model["parameters"][0]["bounds"] = Value::Null;
    assert!(CompiledDocument::from_json(&model.to_string())
        .unwrap_err()
        .message
        .contains("nonnegative bounds"));
}

#[test]
fn robin_exchange_relaxes_to_equilibrium_and_conserves_amount() {
    let mut model = planar(1);
    model["states"] = json!([{
        "name":"liquid","unit":"mg",
        "initial":{"kind":"quantity","quantity":q(2.0,"mg")},
        "rhs":expr(0.0,"mg/h")
    }]);
    model["outputs"] = json!([
        {"name":"liquid_amount","unit":"mg","expression":{"kind":"symbol","name":"liquid"}}
    ]);
    let field = &mut model["spatial"]["fields"][0];
    field["diffusivity"] = expr(2.0, "m2/h");
    field["upper"] = json!({
        "kind":"exchange","compartment":"liquid","volume":q(2.0,"m3"),
        "permeability":expr(3.0,"m/h")
    });
    let time = 0.4;
    let run: RunRequest = serde_json::from_value(request(&[(time, "post")])).unwrap();
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let output = compiled.execute(&run).unwrap().outputs;
    let rate = 12.0 / 7.0 * (1.0 + 1.0 / 2.0);
    let field_amount = (2.0 / 3.0) * (1.0 - (-rate * time).exp());
    assert!((output[2].values[0] - field_amount).abs() < 1e-9);
    assert!((output[0].values[0] + output[2].values[0] - 2.0).abs() < 1e-10);
    model["spatial"]["fields"][0]["upper"]["volume"] = q(0.0, "m3");
    assert!(CompiledDocument::from_json(&model.to_string())
        .unwrap_err()
        .message
        .contains("positive"));
}

#[test]
fn upwind_advection_matches_the_erlang_cell_amounts() {
    let mut model = planar(4);
    let field = &mut model["spatial"]["fields"][0];
    field["initial"] = json!({
        "kind":"conditional","arguments":[
            {"kind":"compare","operator":"lt","arguments":[
                {"kind":"symbol","name":"position"}, expr(0.25,"m")
            ]},
            expr(4.0,"mg/m3"),expr(0.0,"mg/m3")
        ]
    });
    field["diffusivity"] = expr(0.0, "m2/h");
    field["advection"] = json!({
        "velocity":expr(0.5,"m/h"),"inlet_concentration":expr(0.0,"mg/m3")
    });
    let time = 1.25;
    let run: RunRequest = serde_json::from_value(request(&[(time, "post")])).unwrap();
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let output = compiled.execute(&run).unwrap().outputs;
    let transit = 2.0 * time;
    let mut expected_amount = (-transit).exp();
    for (cell, concentration) in output[..4].iter().enumerate() {
        assert!((concentration.values[0] * 0.25 - expected_amount).abs() < 1e-9);
        expected_amount *= transit / (cell + 1) as f64;
    }
    model["spatial"]["fields"][0]["advection"]["velocity"] = expr(-0.5, "m/h");
    assert!(CompiledDocument::from_json(&model.to_string())
        .unwrap_err()
        .message
        .contains("nonnegative"));
}

#[test]
fn nonuniform_layers_match_resistances_in_series() {
    let mut model = planar(3);
    model["spatial"]["axis"]["faces"] = json!([q(0.0, "m"), q(0.2, "m"), q(0.5, "m"), q(1.0, "m")]);
    let field = &mut model["spatial"]["fields"][0];
    field["diffusivity"] =
        json!({"kind":"per_cell","values":[expr(1.0,"m2/h"),expr(1.0,"m2/h"),expr(0.25,"m2/h")]});
    for (end, concentration) in [("lower", 1.0), ("upper", 0.0)] {
        field[end] =
            json!({"kind":"fixed_concentration","concentration":expr(concentration,"mg/m3")});
    }
    model["outputs"] = json!([
        {"name":"layer_flux","unit":"mg/h","expression":{"kind":"symbol","name":"solute_face_2"}}
    ]);
    let run: RunRequest = serde_json::from_value(request(&[(80.0, "post")])).unwrap();
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let output = compiled.execute(&run).unwrap().outputs;
    let flux = 1.0 / (0.5 / 1.0 + 0.5 / 0.25);
    assert!((output[0].values[0] - flux).abs() < 1e-9);
    for (row, expected) in output[1..4].iter().zip([0.96, 0.86, 0.4]) {
        assert!((row.values[0] - expected).abs() < 1e-9);
    }
}

#[test]
fn spherical_diffusion_converges_to_inverse_radius() {
    let run: RunRequest = serde_json::from_value(request(&[(50.0, "post")])).unwrap();
    let mut errors = Vec::new();
    for cells in [8, 16, 32] {
        let mut model = base(cells, 1.0, 2.0, json!({"kind":"spherical"}));
        let field = &mut model["spatial"]["fields"][0];
        field["diffusivity"] = expr(1.0, "m2/h");
        field["lower"] = json!({"kind":"fixed_concentration","concentration":expr(1.0,"mg/m3")});
        field["upper"] = json!({"kind":"fixed_concentration","concentration":expr(0.0,"mg/m3")});
        model["outputs"] = json!([
            {"name":"inner_flux","unit":"mg/h","expression":{"kind":"symbol","name":"solute_face_0"}},
            {"name":"outer_flux","unit":"mg/h","expression":{"kind":"symbol","name":format!("solute_face_{cells}")}}
        ]);
        let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
        let output = compiled.execute(&run).unwrap().outputs;
        assert!((output[0].values[0] - output[1].values[0]).abs() < 1e-8);
        let faces = &compiled.spatial_layout().unwrap().faces;
        let max_error = output[2..2 + cells]
            .iter()
            .zip(faces.windows(2))
            .map(|(column, pair)| {
                let (a, b) = (pair[0], pair[1]);
                let average = 3.0 * (a + b) / (a * a + a * b + b * b) - 1.0;
                (column.values[0] - average).abs()
            })
            .fold(0.0, f64::max);
        errors.push(max_error);
    }
    assert!(
        errors.windows(2).all(|pair| pair[0] / pair[1] > 3.4),
        "{errors:?}"
    );
}

#[test]
fn muscl_improves_translation_and_handles_reversed_flow() {
    fn pulse(x: f64) -> f64 {
        if x.abs() < 0.25 {
            (2.0 * PI * x).cos().powi(4)
        } else {
            0.0
        }
    }
    let elapsed = 0.2;
    let run: RunRequest =
        serde_json::from_value(request(&[(0.0, "post"), (elapsed, "post")])).unwrap();
    let test = |cells, speed, scheme| {
        let mut model = planar(cells);
        let field = &mut model["spatial"]["fields"][0];
        field["diffusivity"] = expr(0.0, "m2/h");
        let offset = json!({"kind":"binary","operator":"subtract","arguments":[{"kind":"symbol","name":"position"},expr(0.5,"m")]});
        let angle =
            json!({"kind":"binary","operator":"multiply","arguments":[offset,expr(2.0*PI,"1/m")]});
        field["initial"] = json!({"kind":"conditional","arguments":[
            {"kind":"compare","operator":"lt","arguments":[{"kind":"call","name":"abs","arguments":[offset]},expr(0.25,"m")]},
            {"kind":"binary","operator":"multiply","arguments":[expr(1.0,"mg/m3"),
                {"kind":"binary","operator":"power","arguments":[{"kind":"call","name":"cos","arguments":[angle]},{"kind":"literal","value":4.0}]}]},
            expr(0.0,"mg/m3")
        ]});
        field["advection"] = json!({"velocity":expr(speed,"m/h"),"scheme":scheme,
            "inlet_concentration":expr(0.0,"mg/m3"),"upper_inlet_concentration":expr(0.0,"mg/m3")});
        let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
        let result = compiled.execute(&run).unwrap();
        let centers = &compiled.spatial_layout().unwrap().centers;
        result.outputs[..cells]
            .iter()
            .zip(centers)
            .map(|(col, x)| {
                assert!((-1e-9..1.001).contains(&col.values[1]));
                (col.values[1] - pulse(x - 0.5 - speed * elapsed)).abs() / cells as f64
            })
            .sum::<f64>()
    };
    let coarse = test(32, 0.5, "muscl");
    let fine = test(64, 0.5, "muscl");
    let reversed = test(64, -0.5, "muscl");
    let upwind = test(64, 0.5, "upwind");
    assert!(
        coarse / fine > 2.5 && upwind / fine > 2.0,
        "{coarse} {fine} {upwind}"
    );
    assert!((reversed - fine).abs() < 1e-8, "{reversed} {fine}");
}

fn cartesian(name: &str, cells: usize, unit: &str) -> Value {
    json!({"kind":"continuous","axis":{
        "name":name,"cells":cells,"lower":q(0.0,unit),"upper":q(1.0,unit),
        "geometry":{"kind":"cartesian"}
    }})
}

fn tensor(axes: Vec<Value>, unit: &str) -> Value {
    let mut model = planar(1);
    model["spatial"].as_object_mut().unwrap().remove("axis");
    model["spatial"]["axes"] = json!(axes);
    let field = &mut model["spatial"]["fields"][0];
    field.as_object_mut().unwrap().remove("diffusivity");
    field["unit"] = json!(unit);
    field["initial"] = expr(0.0, unit);
    field["reaction"] = expr(0.0, &format!("({unit})/h"));
    model
}

#[test]
fn tensor_diffusion_converges_to_the_two_dimensional_neumann_mode() {
    let run: RunRequest = serde_json::from_value(request(&[(0.3, "post")])).unwrap();
    let amplitude = 0.25;
    let mut errors = Vec::new();
    for n in [8, 16, 24] {
        let mut model = tensor(
            vec![cartesian("x", n, "m"), cartesian("y", n, "m")],
            "mg/m2",
        );
        let half = PI / (2.0 * n as f64);
        let average = (half.sin() / half).powi(2);
        let cos = |axis| {
            json!({"kind":"call","name":"cos","arguments":[
                {"kind":"binary","operator":"multiply","arguments":[{"kind":"symbol","name":axis},expr(PI,"1/m")]}
            ]})
        };
        let field = &mut model["spatial"]["fields"][0];
        field["operators"] = json!({
            "x":{"kind":"continuous","diffusivity":expr(0.1,"m2/h")},
            "y":{"kind":"continuous","diffusivity":expr(0.2,"m2/h")}
        });
        field["initial"] = json!({"kind":"binary","operator":"add","arguments":[expr(1.0,"mg/m2"),
        {"kind":"binary","operator":"multiply","arguments":[expr(amplitude*average,"mg/m2"),
            {"kind":"binary","operator":"multiply","arguments":[cos("x"),cos("y")]}
        ]}]});
        let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
        let result = compiled.execute(&run).unwrap();
        let layout = compiled.spatial_layout().unwrap();
        assert_eq!(layout.shape, [n, n]);
        assert!((result.outputs.last().unwrap().values[0] - 1.0).abs() < 1e-10);
        let scale = amplitude * average * (-0.3_f64 * 0.3 * PI.powi(2)).exp();
        let max_error = result.outputs[..n * n]
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let x = PI * (index / n) as f64 / n as f64 + half;
                let y = PI * (index % n) as f64 / n as f64 + half;
                (column.values[0] - (1.0 + scale * x.cos() * y.cos())).abs()
            })
            .fold(0.0, f64::max);
        errors.push(max_error);
    }
    assert!(
        errors[0] / errors[1] > 3.7 && errors[1] / errors[2] > 2.1,
        "{errors:?}"
    );
}

#[test]
fn tensor_category_transfer_conserves_amount_with_unequal_storage() {
    let categories = json!({"kind":"categorical","name":"tissue","categories":[
        {"name":"vascular","measure":q(1.0,"L")},{"name":"interstitial","measure":q(2.0,"L")}
    ]});
    let mut model = tensor(vec![cartesian("x", 2, "m"), categories], "mg/(L.m)");
    let field = &mut model["spatial"]["fields"][0];
    field["initial"] = json!({"kind":"conditional","arguments":[
        {"kind":"compare","operator":"eq","arguments":[{"kind":"symbol","name":"tissue"},expr(0.0,"1")]},
        expr(1.0,"mg/(L.m)"),expr(0.0,"mg/(L.m)")
    ]});
    field["operators"] = json!({"tissue":{"kind":"categorical","transfers":[
        {"from":"vascular","to":"interstitial","rate":expr(2.0,"1/h")},
        {"from":"interstitial","to":"vascular","rate":expr(1.0,"1/h")}
    ]}});
    field["account"] = json!(true);
    model["spatial"]["reductions"] = json!([
        {"name":"vascular_amount","field":"solute","unit":"mg","select":{"tissue":"vascular"}}
    ]);
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let time = 0.5;
    let run: RunRequest = serde_json::from_value(request(&[(time, "post")])).unwrap();
    let result = compiled.execute(&run).unwrap();
    let output = |name| {
        result
            .outputs
            .iter()
            .find(|o| o.name == name)
            .unwrap()
            .values[0]
    };
    let vascular = 1.0 / 3.0 + 2.0 / 3.0 * (-3.0 * time).exp();
    assert!((output("vascular_amount") - vascular).abs() < 1e-8);
    assert!((output("solute_cell_1") - (1.0 - vascular) / 2.0).abs() < 1e-8);
    assert!((output("solute_total") - 1.0).abs() < 1e-10);
    assert_eq!(output("solute_boundary_amount"), 0.0);
    assert_eq!(output("solute_reaction_amount"), 0.0);
}

#[test]
fn renewal_and_accounting_close_against_independent_chain() {
    let mut model = tensor(vec![cartesian("age", 2, "h")], "mg/h");
    let field = &mut model["spatial"]["fields"][0];
    field["account"] = json!(true);
    field["operators"] = json!({"age":{"kind":"continuous",
        "lower":{"kind":"inward_flux","density":expr(2.0,"mg/h")},
        "advection":{"velocity":expr(1.0,"1"),"inlet_concentration":expr(0.0,"mg/h")}
    }});
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let t = 0.5;
    let run: RunRequest = serde_json::from_value(request(&[(t, "post")])).unwrap();
    let result = compiled.execute(&run).unwrap();
    let output = |name| {
        result
            .outputs
            .iter()
            .find(|o| o.name == name)
            .unwrap()
            .values[0]
    };
    assert!((output("solute_cell_0") - 2.0 * (1.0 - (-2.0 * t).exp())).abs() < 1e-8);
    assert!(
        (output("solute_cell_1") - 2.0 * (1.0 - (1.0 + 2.0 * t) * (-2.0 * t).exp())).abs() < 1e-8
    );
    assert!((output("solute_total") - output("solute_boundary_amount")).abs() < 1e-10);
}

#[test]
fn sparse_tensor_assembles_and_runs_1600_cells() {
    let n = 40;
    let mut model = tensor(
        vec![cartesian("x", n, "m"), cartesian("y", n, "m")],
        "mg/m2",
    );
    let field = &mut model["spatial"]["fields"][0];
    field["sample"] = json!(false);
    field["initial"] = expr(1.0, "mg/m2");
    field["operators"] = json!({
        "x":{"kind":"continuous","diffusivity":expr(0.1,"m2/h")},
        "y":{"kind":"continuous","diffusivity":expr(0.2,"m2/h")}
    });
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let req: RunRequest = serde_json::from_value(request(&[(0.01, "post")])).unwrap();
    let output = compiled.execute(&req).unwrap();
    assert!((output.outputs[0].values[0] - 1.0).abs() < 1e-12);
}

#[test]
fn spatial_forward_sensitivity_and_fit_recover_diffusivity() {
    use qspquest_core::fit::{
        FitBound, FitStatus, GaussianError, GaussianErrorModel, GaussianFitRequest,
        GaussianObjectiveRequest, GaussianObservation,
    };
    use qspquest_core::run::SensitivityRequest;
    use qspquest_modeling::document::sensitivity::CompiledSensitivityDocument;

    let mut model = planar(1);
    model["parameters"] = json!([
        {"name":"diffusion","default":q(0.3,"m2/h"),"bounds":[q(0.05,"m2/h"),q(1.0,"m2/h")],
         "transform":"identity","fixed":false,"description":""},
        {"name":"initial_level","default":q(0.2,"mg/m3"),"bounds":[q(0.0,"mg/m3"),q(1.0,"mg/m3")],"transform":"identity","fixed":false,"description":""}
    ]);
    let field = &mut model["spatial"]["fields"][0];
    field["initial"] = json!({"kind":"symbol","name":"initial_level"});
    field["diffusivity"] = json!({"kind":"parameter","name":"diffusion"});
    field["lower"] = json!({"kind":"fixed_concentration","concentration":expr(1.0,"mg/m3")});
    let source: ModelDocument = serde_json::from_value(model).unwrap();
    let samples = [
        (0.25, "post"),
        (0.65, "post"),
        (1.25, "post"),
        (2.0, "post"),
    ];
    let make_request = |parameters: &[&str]| -> SensitivityRequest {
        let mut tolerances = json!({});
        for parameter in parameters {
            tolerances[*parameter] = json!({"solute_cell_0": q(1e-11,
                if *parameter == "diffusion" { "(mg/m3)/(m2/h)" } else { "1" })});
        }
        serde_json::from_value(json!({
            "schema":"qspquest.sensitivity/v0.1","run":request(&samples),
            "with_respect_to":parameters,"derivative_absolute_tolerances":tolerances
        }))
        .unwrap()
    };
    let sensitivity = make_request(&["diffusion", "initial_level"]);
    let compiled =
        CompiledSensitivityDocument::compile(&source, &sensitivity.with_respect_to).unwrap();
    let data = compiled.run(&sensitivity).unwrap();
    let primal = CompiledDocument::compile(&source)
        .unwrap()
        .execute(&sensitivity.run)
        .unwrap();
    assert_eq!(
        data.result.identity.model_content_hash,
        primal.identity.model_content_hash
    );
    for (index, (time, _)) in samples.iter().enumerate() {
        let exp = (-0.6 * time).exp();
        let lookup = |parameter| {
            data.derivatives
                .iter()
                .find(|col| col.parameter == parameter && col.output == "solute_cell_0")
                .unwrap()
                .values[index]
        };
        assert!((lookup("diffusion") - 1.6 * time * exp).abs() < 5e-8);
        assert!((lookup("initial_level") - exp).abs() < 5e-8);
    }
    let simulation = make_request(&["diffusion"]);
    let compiled =
        CompiledSensitivityDocument::compile(&source, &simulation.with_respect_to).unwrap();
    let truth = 0.48;
    let observations = samples
        .iter()
        .enumerate()
        .map(|(row, (time, _))| GaussianObservation {
            row,
            output: "solute_cell_0".into(),
            value: serde_json::from_value(q(1.0 - 0.8 * (-2.0 * truth * time).exp(), "mg/m3"))
                .unwrap(),
            error: GaussianError {
                additive_sd: serde_json::from_value(q(0.02, "mg/m3")).unwrap(),
                proportional_sd: 0.0,
                model: GaussianErrorModel::Normal,
            },
            censoring: None,
        })
        .collect();
    let fit = compiled
        .fit_gaussian(&GaussianFitRequest {
            objective: GaussianObjectiveRequest {
                simulation,
                observations,
                priors: Vec::new(),
            },
            bounds: vec![FitBound {
                parameter: "diffusion".into(),
                lower: serde_json::from_value(q(0.05, "m2/h")).unwrap(),
                upper: serde_json::from_value(q(1.0, "m2/h")).unwrap(),
            }],
            max_evaluations: 120,
            max_iterations: 100,
            gradient_tolerance: 1e-5,
        })
        .unwrap();
    assert_eq!(fit.status, FitStatus::Converged, "{fit:?}");
    assert!((fit.parameters["diffusion"].value - truth).abs() < 1e-6);
}

#[test]
fn spatial_cell_initial_dose_and_time_derivatives_match_exponential_decay() {
    use qspquest_modeling::analysis::{execute_request, NoControl};

    let mut model = planar(1);
    let field = &mut model["spatial"]["fields"][0];
    field["diffusivity"] = expr(0.0, "m2/h");
    field["dose_unit"] = json!("mg");
    field["reaction"] = json!({"kind":"binary","operator":"multiply","arguments":[
        expr(-0.5,"1/h"),{"kind":"symbol","name":"solute"}
    ]});
    let model = CompiledDocument::from_json(&model.to_string()).unwrap();
    let mut run = request(&[(0.25, "post"), (1.0, "post"), (1.5, "post")]);
    run["regimen"]["administrations"] = json!([{
        "target":"solute_cell_0","time":q(0.5,"h"),"amount":q(0.9,"mg"),
        "delivery":{"kind":"bolus"},"bioavailability":1.0
    }]);
    let arguments = json!({
        "run":run,"relative_tolerance":1e-4,"absolute_tolerance":1e-7,
        "parameters":[
            {"name":"initial","initial":0.2,"lower":0.1,"upper":0.3,"unit":"mg/m3","path":["initial_states","solute_cell_0"]},
            {"name":"amount","initial":0.9,"lower":0.4,"upper":1.5,"unit":"mg","path":["regimen","administrations",0,"amount"]},
            {"name":"time","initial":0.5,"lower":0.3,"upper":0.7,"unit":"h","path":["regimen","administrations",0,"time"]}
        ]
    });
    let mut request_json = json!({"schema":"qspquest.analysis/v0.2","operation":"event_sensitivities","arguments":arguments});
    let result = execute_request(Some(&model), &request_json, &mut NoControl).unwrap();
    let test = |name: &str, values: &[f64]| {
        let answer = result["derivatives"][name]["solute_cell_0"]["values"]
            .as_array()
            .unwrap();
        for (actual, expected) in answer.iter().zip(values) {
            assert!(
                (actual.as_f64().unwrap() - expected).abs() < 2e-6,
                "{name}: {actual} vs {expected}"
            );
        }
    };
    let e = |t: f64| (-0.5 * t).exp();
    test("initial", &[e(0.25), e(1.0), e(1.5)]);
    test("amount", &[0.0, e(0.5), e(1.0)]);
    test("time", &[0.0, 0.45 * e(0.5), 0.45 * e(1.0)]);

    request_json["arguments"]["run"]["regimen"]["observations"][0]["time"] = q(0.5, "h");
    let error = execute_request(Some(&model), &request_json, &mut NoControl).unwrap_err();
    assert_eq!(error.code, "unsupported");
    assert!(error.message.contains("crosses an observation"));
}

#[test]
fn large_transport_free_field_uses_a_bounded_solver_path() {
    let categories = (0..1400)
        .map(|index| json!({"name":format!("region_{index}")}))
        .collect::<Vec<_>>();
    let mut model = tensor(
        vec![json!({"kind":"categorical","name":"region","categories":categories})],
        "mg",
    );
    let field = &mut model["spatial"]["fields"][0];
    field["sample"] = json!(false);
    field["initial"] = expr(1.0, "mg");
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let run = serde_json::from_value(request(&[(0.01, "post")])).unwrap();
    let result = compiled.execute(&run).unwrap();
    assert!((result.outputs[0].values[0] - 1400.0).abs() < 1e-11);
}

#[test]
fn unit_converted_explicit_faces_match_declared_bounds() {
    let mut model = planar(2);
    model["spatial"]["axis"]["upper"] = q(0.35, "m");
    model["spatial"]["axis"]["faces"] = json!([q(0.0, "mm"), q(10.0, "cm"), q(35.0, "cm")]);
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    assert_eq!(compiled.spatial_layout().unwrap().faces, [0.0, 0.1, 0.35]);
}

#[test]
fn expanded_spatial_integral_has_smooth_forward_derivative() {
    use qspquest_core::run::SensitivityRequest;
    use qspquest_modeling::document::sensitivity::CompiledSensitivityDocument;

    let mut model = planar(70);
    model["parameters"] = json!([
        {"name":"decay","default":q(0.4,"1/h"),"bounds":[q(0.0,"1/h"),q(2.0,"1/h")],
        "transform":"identity","fixed":false,"description":""}
    ]);
    let field = &mut model["spatial"]["fields"][0];
    field["sample"] = json!(false);
    field["initial"] = expr(2.0, "mg/m3");
    field["diffusivity"] = expr(0.0, "m2/h");
    field["reaction"] = json!({"kind":"unary","operator":"negative","arguments":[
        {"kind":"binary","operator":"multiply","arguments":[
            {"kind":"symbol","name":"decay"},{"kind":"symbol","name":"solute"}
        ]}
    ]});
    let source = serde_json::from_value(model).unwrap();
    let tolerance = (0..70)
        .map(|i| (format!("solute_cell_{i}"), q(1e-11, "mg.h/m3")))
        .collect::<serde_json::Map<_, _>>();
    let request: SensitivityRequest = serde_json::from_value(json!({
        "schema":"qspquest.sensitivity/v0.1",
        "run":request(&[(1.0,"post")]),
        "with_respect_to":["decay"],
        "derivative_absolute_tolerances":{"decay":tolerance}
    }))
    .unwrap();
    let compiled = CompiledSensitivityDocument::compile(&source, &request.with_respect_to).unwrap();
    let result = compiled.run(&request).unwrap();
    assert_eq!(result.derivatives[0].output, "solute_total");
    assert!((result.derivatives[0].values[0] + 2.0 * (-0.4_f64).exp()).abs() < 1e-7);
}

#[test]
fn moving_same_cell_doses_reject_a_split_coincidence() {
    use qspquest_modeling::analysis::{execute_request, NoControl};

    let mut model = planar(1);
    let field = &mut model["spatial"]["fields"][0];
    field["diffusivity"] = expr(0.0, "m2/h");
    field["dose_unit"] = json!("mg");
    field["reaction"] = json!({"kind":"binary","operator":"multiply","arguments":[
        expr(-1.0,"m3/(mg.h)"),
        {"kind":"binary","operator":"power","arguments":[{"kind":"symbol","name":"solute"},{"kind":"literal","value":2.0}]}
    ]});
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let mut run = request(&[(1.5, "post")]);
    run["regimen"]["administrations"] = json!([1.0, 2.0]
        .into_iter()
        .map(|amount| json!({
            "target":"solute_cell_0", "time":q(0.5,"h"), "amount":q(amount,"mg"),
            "delivery":{"kind":"bolus"}, "bioavailability":1.0
        }))
        .collect::<Vec<_>>());
    let analysis = json!({
        "schema":"qspquest.analysis/v0.2", "operation":"event_sensitivities",
        "arguments":{"run":run,"parameters":[
            {"name":"time","initial":0.5,"lower":0.3,"upper":0.7,"unit":"h",
            "path":["regimen","administrations",0,"time"]}
        ]}
    });
    let error = execute_request(Some(&compiled), &analysis, &mut NoControl).unwrap_err();
    assert_eq!(error.code, "unsupported");
    assert!(error.message.contains("changes event order"));
}

#[test]
fn replicated_spatial_sources_respect_source_expression_limit() {
    let mut model = tensor(
        vec![cartesian("x", 4, "m"), cartesian("y", 4, "m")],
        "mg/m2",
    );
    let field = &mut model["spatial"]["fields"][0];
    let mut large = expr(1.0, "mg/m2");
    for _ in 0..8 {
        large = json!({"kind":"binary","operator":"add","arguments":[large.clone(),large]});
    }
    field["operators"] = json!({"x":{"kind":"continuous","diffusivity":expr(0.1,"m2/h"),
        "lower":{"kind":"fixed_concentration","concentration":large}
    }});
    let error = CompiledDocument::from_json(&model.to_string()).unwrap_err();
    assert_eq!(error.code, qspquest_core::ErrorCode::ExpressionLimit);
    assert_eq!(error.expression.as_deref(), Some("spatial"));
}

#[test]
fn spatial_reset_and_covariate_step_derivatives_match_analytic_solution() {
    use qspquest_modeling::analysis::{execute_request, NoControl};

    let mut model = planar(1);
    model["covariates"] = json!([
        {"name":"decay","unit":"1/h","interpolation":"step","default":q(0.3,"1/h")}
    ]);
    let field = &mut model["spatial"]["fields"][0];
    field["diffusivity"] = expr(0.0, "m2/h");
    field["reaction"] = json!({"kind":"unary","operator":"negative","arguments":[
        {"kind":"binary","operator":"multiply","arguments":[
            {"kind":"symbol","name":"solute"},{"kind":"symbol","name":"decay"}
        ]}
    ]});
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let mut run = request(&[(0.75, "post"), (1.0, "post")]);
    run["regimen"]["resets"] = json!([
        {"target":"solute_cell_0","time":q(0.25,"h"),"value":q(1.5,"mg/m3"),
         "order":0,"active_inputs":"continue"}
    ]);
    run["regimen"]["covariate_changes"] = json!([
        {"name":"decay","time":q(0.5,"h"),"value":q(0.7,"1/h")}
    ]);
    let result = execute_request(
        Some(&compiled),
        &json!({
            "schema":"qspquest.analysis/v0.2", "operation":"event_sensitivities",
            "arguments":{"run":run,"parameters":[
                {"name":"reset_time","initial":0.25,"lower":0.15,"upper":0.35,"unit":"h",
                 "path":["regimen","resets",0,"time"]},
                {"name":"step_time","initial":0.5,"lower":0.4,"upper":0.6,"unit":"h",
                 "path":["regimen","covariate_changes",0,"time"]},
                {"name":"new_decay","initial":0.7,"lower":0.5,"upper":1.0,"unit":"1/h",
                 "path":["regimen","covariate_changes",0,"value"]}
            ]}
        }),
        &mut NoControl,
    )
    .unwrap();
    for (index, t) in [0.75, 1.0].into_iter().enumerate() {
        let value = 1.5 * (-0.3_f64 * 0.25 - 0.7 * (t - 0.5)).exp();
        for (name, expected) in [
            ("reset_time", 0.3 * value),
            ("step_time", 0.4 * value),
            ("new_decay", -(t - 0.5) * value),
        ] {
            let actual = result["derivatives"][name]["solute_cell_0"]["values"][index]
                .as_f64()
                .unwrap();
            assert!(
                (actual - expected).abs() < 2e-6,
                "{name}: {actual} versus {expected}"
            );
        }
    }
}

#[test]
fn weighted_reduction_groups_by_expression_size() {
    let count = 40;
    let mut model = planar(count);
    model["spatial"]["fields"][0]["initial"] = expr(1.0, "mg/m3");
    let x = json!({"kind":"binary","operator":"divide","arguments":[
        {"kind":"symbol","name":"position"},expr(1.0,"m")
    ]});
    let weight = json!({"kind":"binary","operator":"add","arguments":[
        {"kind":"binary","operator":"add","arguments":[expr(1.0,"1"),x]},
        {"kind":"binary","operator":"power","arguments":[x,{"kind":"literal","value":2.0}]}
    ]});
    model["spatial"]["reductions"] = json!([
        {"field":"solute", "name":"weighted_total","unit":"mg","weight":weight}
    ]);
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let run = serde_json::from_value(request(&[(0.1, "post")])).unwrap();
    let result = compiled.execute(&run).unwrap();
    let integral = result
        .outputs
        .iter()
        .find(|output| output.name == "weighted_total")
        .unwrap()
        .values[0];
    let exact_midpoint = 1.0 + 0.5 + 1.0 / 3.0 - 1.0 / (12.0 * (count * count) as f64);
    assert!((integral - exact_midpoint).abs() < 1e-10);
}

#[test]
fn numerical_spatial_derivatives_reject_a_symmetric_cusp() {
    use qspquest_modeling::analysis::{execute_request, NoControl};

    let mut model = planar(1);
    let field = &mut model["spatial"]["fields"][0];
    field["diffusivity"] = expr(0.0, "m2/h");
    field["dose_unit"] = json!("mg");
    model["outputs"] = json!([{"name":"deviation","unit":"mg/m3","expression":{
        "kind":"call","name":"abs","arguments":[
            {"kind":"binary","operator":"subtract","arguments":[{"kind":"symbol","name":"solute_cell_0"},expr(1.0,"mg/m3")]}
        ]
    }}]);
    let compiled = CompiledDocument::from_json(&model.to_string()).unwrap();
    let mut run = request(&[(1.0, "post")]);
    run["regimen"]["administrations"] = json!([
        {"target":"solute_cell_0","time":q(0.25,"h"),"amount":q(1.0,"mg"),
         "delivery":{"kind":"bolus"},"bioavailability":1.0}
    ]);
    let error = execute_request(
        Some(&compiled),
        &json!({
            "schema":"qspquest.analysis/v0.2","operation":"event_sensitivities",
            "arguments":{"run":run,"parameters":[
                {"name":"amount","initial":1.0,"lower":0.5,"upper":1.5,"unit":"mg",
                 "path":["regimen","administrations",0,"amount"]}
            ]}
        }),
        &mut NoControl,
    )
    .unwrap_err();
    assert_eq!(error.code, "unsupported");
    assert!(error.message.contains("discontinuous or unresolved"));
}
