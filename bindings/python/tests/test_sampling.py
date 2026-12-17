"""Global sensitivity, virtual populations and posterior sampling from Python."""

import math
from pathlib import Path
import pytest
from qspquest import CompiledModel, QSPQuestError

EXAMPLES = Path(__file__).resolve().parents[3] / "examples" / "synthetic"
TIMES = (0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 24.0)


def model():
    return CompiledModel((EXAMPLES / "absorption.qsp").read_text())


def run():
    return {
        "schema": "qspquest.run/v0.1",
        "solver": "analytic_linear_pk",
        "budgets": {"solver_callbacks": 1000000, "events": 1000, "output_values": 100000},
        "regimen": {
            "end": {"value": 24.0, "unit": "h"},
            "samples": [],
            "observations": [{"time": {"value": t, "unit": "h"}, "side": "post"} for t in TIMES],
            "administrations": [{
                "target": "depot",
                "time": {"value": 0.0, "unit": "h"},
                "amount": {"value": 320.0, "unit": "mg"},
                "delivery": {"kind": "bolus"},
                "bioavailability": 1.0,
            }],
            "rtol": 1e-9,
            "atol": 1e-11,
        },
    }


def oral(t, cl=0.8, vc=6.0, ka=1.2):
    k = cl / vc
    return 320.0 / vc * ka / (ka - k) * (math.exp(-k * t) - math.exp(-ka * t))


def ranges():
    log = {"kind": "log_uniform"}
    return {
        "cl": {"lower": 0.4, "upper": 1.6, "unit": "L/h", "distribution": log},
        "vc": {"lower": 3.0, "upper": 12.0, "unit": "L", "distribution": log},
        "ka": {"lower": 0.6, "upper": 2.4, "unit": "1/h", "distribution": log},
    }


def test_exposure_variance_is_driven_by_clearance_and_early_concentration_by_absorption():
    result = model().global_sensitivity(
        run(),
        ranges(),
        [{"output": "cp", "metric": "auc"}, {"output": "cp", "row": 0, "name": "early"}],
        base_samples=256,
        bootstrap=50,
        seed=4,
    )
    auc, early = result["readouts"]
    total = {e["parameter"]: e["estimate"] for e in auc["total_order"]}
    # AUC(0-24 h) is close to dose / CL, so clearance dominates.
    assert total["cl"] > 0.7 and total["cl"] > total["vc"] > total["ka"] - 0.05
    first = {e["parameter"]: e["estimate"] for e in early["first_order"]}
    # At 15 minutes the concentration is about dose * ka * t / vc.
    assert first["ka"] > first["cl"] and first["vc"] > first["cl"]
    assert [p["name"] for p in result["parameters"]] == ["cl", "vc", "ka"]
    assert result["simulations"] == 256 * 5
    assert "cl: log_uniform on [0.4, 1.6] L/h" in result.summary()


def test_virtual_patients_satisfy_their_plausibility_ranges():
    result = model().virtual_population(
        run(),
        ranges(),
        [{"output": "cp", "metric": "cmax"}],
        constraints=[{"readout": "cp.cmax", "lower": 20.0, "upper": 40.0}],
        count=50,
        seed=8,
    )
    assert result["status"] == "complete"
    patients = result["virtual_patients"]
    assert len(patients) == 50
    assert all(20.0 <= p["readouts"]["cp.cmax"] <= 40.0 for p in patients)
    assert len(result["parameter_draws"]) == 50
    assert "ka: log_uniform on [0.6, 2.4] 1/h" in result.summary()
    typical = {"cl": {"value": 0.8, "unit": "L/h"}, "vc": {"value": 6.0, "unit": "L"},
               "ka": {"value": 1.2, "unit": "1/h"}}
    compared = model().compare_regimens(
        {"base": run()}, typical, None, "cp",
        parameter_draws=result["parameter_draws"], subjects=10, seed=3)
    assert compared["variability"] == "parameter_draws_only"
    # Each compared subject is one plausible patient, so its Cmax is in range.
    assert all(20.0 <= m["cmax"] <= 40.0 for m in compared["regimens"]["base"]["subject_metrics"])


def test_posterior_concentrates_near_the_generating_parameters():
    observations = [
        {"row": i, "output": "cp", "value": {"value": oral(t), "unit": "mg/L"}}
        for i, t in enumerate(TIMES)
    ]
    result = model().sample_posterior(
        ranges(),
        {"model": "lognormal", "proportional": 0.05},
        run=run(),
        observations=observations,
        chains=4,
        warmup=4000,
        samples=6000,
        seed=12,
    )
    assert result["status"] == "diagnostics_passed", result["warnings"]
    assert result.summary().startswith("Posterior diagnostics passed")
    medians = {s["name"]: s["values"][1] for s in result["summary"]}
    for name, truth in {"cl": 0.8, "vc": 6.0, "ka": 1.2}.items():
        assert abs(math.log(medians[name] / truth)) < 0.1, (name, medians[name])
    rows = result["posterior_predictive"]["rows"]
    assert len(rows) == len(TIMES)


def test_requests_over_budget_are_refused_before_simulating():
    with pytest.raises(QSPQuestError) as error:
        model().global_sensitivity(run(), ranges(), [{"output": "cp", "metric": "auc"}], max_simulations=100)
    assert error.value.code == "budget"


def test_population_checkpoint_resumes_only_on_the_build_that_wrote_it(tmp_path):
    import json
    from qspquest import AnalysisControl
    from qspquest.control import _digest

    options = dict(
        constraints=[{"readout": "cp.cmax", "lower": 20.0, "upper": 40.0}],
        count=50, seed=8,
    )
    readouts = [{"output": "cp", "metric": "cmax"}]
    whole = model().virtual_population(run(), ranges(), readouts, **options)
    path = tmp_path / "population.json"

    def progress(event):
        control.cancel()

    control = AnalysisControl(checkpoint=path, checkpoint_every=1, progress=progress)
    with pytest.raises(QSPQuestError) as stopped:
        model().virtual_population(run(), ranges(), readouts, control=control, **options)
    assert stopped.value.code == "cancelled"
    saved = path.read_text()
    # The same checkpoint written by another build of the same source.
    document = json.loads(saved)
    document["payload"]["context"]["context"]["build"]["target"] = "other-target"
    document["sha256"] = _digest(document["payload"])
    path.write_text(json.dumps(document))
    with pytest.raises(QSPQuestError) as refused:
        model().virtual_population(
            run(), ranges(), readouts,
            control=AnalysisControl(checkpoint=path, resume=True), **options)
    assert refused.value.code == "checkpoint"
    path.write_text(saved)
    resumed = model().virtual_population(
        run(), ranges(), readouts,
        control=AnalysisControl(checkpoint=path, resume=True), **options)
    assert resumed["virtual_patients"] == whole["virtual_patients"]


def test_summaries_carry_native_analysis_warnings():
    from qspquest.friendly import AnalysisResult

    text = AnalysisResult(
        {"status": "complete", "parameters": [],
         "warnings": ["2 of 64 base samples failed and were excluded"]}
    ).summary()
    assert "2 of 64 base samples failed and were excluded" in text
