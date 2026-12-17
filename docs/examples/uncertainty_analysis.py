"""Global sensitivity, a virtual population and posterior sampling for a synthetic oral PK model."""
import argparse
import json
import math
from pathlib import Path

import qspquest as qq

ROOT = Path(__file__).resolve().parents[2]
TIMES = (0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 24.0)
DOSE_MG = 320.0


def run(dose_mg=DOSE_MG):
    """One oral dose (320 mg by default), sampled at eight times over 24 h."""
    return {
        "schema": "qspquest.run/v0.1",
        "solver": "analytic_linear_pk",
        "budgets": {"solver_callbacks": 1000000, "events": 1000, "output_values": 100000},
        "regimen": {
            "end": qq.quantity(24.0, "h"),
            "samples": [],
            "observations": [{"time": qq.quantity(t, "h"), "side": "post"} for t in TIMES],
            "administrations": [{
                "target": "depot",
                "time": qq.quantity(0.0, "h"),
                "amount": qq.quantity(dose_mg, "mg"),
                "delivery": {"kind": "bolus"},
                "bioavailability": 1.0,
            }],
            "rtol": 1e-9,
            "atol": 1e-11,
        },
    }


def ranges():
    """Log-uniform uncertainty over a fourfold range for each parameter."""
    log = {"kind": "log_uniform"}
    return {
        "cl": {"lower": 0.4, "upper": 1.6, "unit": "L/h", "distribution": log},
        "vc": {"lower": 3.0, "upper": 12.0, "unit": "L", "distribution": log},
        "ka": {"lower": 0.6, "upper": 2.4, "unit": "1/h", "distribution": log},
    }


def synthetic_observations(cl=0.8, vc=6.0, ka=1.2):
    """Noise-free concentrations from the closed-form oral one-compartment solution."""
    k = cl / vc
    return [{"row": row, "output": "cp", "value": qq.quantity(
        DOSE_MG / vc * ka / (ka - k) * (math.exp(-k * t) - math.exp(-ka * t)), "mg/L")}
        for row, t in enumerate(TIMES)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workers", type=int, default=1)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    model = qq.CompiledModel((ROOT / "examples/synthetic/absorption.qsp").read_text())

    sensitivity = model.global_sensitivity(
        run(), ranges(),
        [{"output": "cp", "metric": "auc"}, {"output": "cp", "row": 0, "name": "early"}],
        base_samples=512, bootstrap=200, seed=4, workers=args.workers)

    population = model.virtual_population(
        run(), ranges(), [{"output": "cp", "metric": "cmax"}],
        constraints=[{"readout": "cp.cmax", "lower": 20.0, "upper": 40.0}],
        count=200, seed=8, workers=args.workers,
        calibration={"targets": [{"readout": "cp.cmax", "mean": 30.0, "sd": 4.0}]})

    # The plausible patients under a doubled dose, with no extra variability.
    typical = {"cl": qq.quantity(0.8, "L/h"), "vc": qq.quantity(6.0, "L"),
               "ka": qq.quantity(1.2, "1/h")}
    comparison = model.compare_regimens(
        {"320 mg": run(), "640 mg": run(640.0)}, typical, None, "cp",
        parameter_draws=population["parameter_draws"], subjects=200, seed=3,
        workers=args.workers)

    posterior = model.sample_posterior(
        ranges(), {"model": "lognormal", "proportional": 0.05},
        run=run(), observations=synthetic_observations(),
        chains=4, warmup=4000, samples=6000, seed=12, workers=args.workers)

    with args.output.open("x", encoding="utf-8") as output:
        json.dump({"global_sensitivity": sensitivity, "virtual_population": population,
                   "regimen_comparison": comparison, "posterior": posterior},
                  output, indent=2, allow_nan=False)
        output.write("\n")

    def indices(readout, family):
        return {e["parameter"]: round(e["estimate"], 2) for e in readout[family]}

    auc, early = sensitivity["readouts"]
    metrics = [comparison["regimens"][label]["subject_metrics"] for label in ("320 mg", "640 mg")]
    ratios = [high["auc"] / low["auc"] for low, high in zip(*metrics)]
    print(json.dumps({
        "auc_total_order": indices(auc, "total_order"),
        "early_first_order": indices(early, "first_order"),
        "virtual_population": {
            "status": population["status"],
            "patients": len(population["virtual_patients"]),
            "acceptance_rate": round(population["acceptance_rate"], 3),
            "calibration": population["calibration"]["status"],
            "calibrated_cmax": {k: round(population["calibration"]["targets"][0][k], 2)
                                for k in ("weighted_mean", "weighted_sd")},
        },
        "regimen_comparison": {
            "variability": comparison["variability"],
            "subjects": len(ratios),
            "auc_ratio_range": [round(min(ratios), 6), round(max(ratios), 6)],
        },
        "posterior": {
            "status": posterior["status"],
            "medians": {s["name"]: round(s["values"][1], 3) for s in posterior["summary"]},
            "max_rhat": round(max(s["rhat"] for s in posterior["summary"]), 3),
        },
    }, indent=2))


if __name__ == "__main__":
    main()
