# Simulate and fit a spatial exchange model

Use a two-axis tissue model to combine diffusion along a continuous coordinate
with exchange between vascular and interstitial categories. The model starts
with 1 mg in the vascular category, uses sealed ends and tracks each category
with its own storage measure. Its spatial integral provides an observation
for fitting one exchange rate.

## Run the model

Use the [build guide](../installation.md) to install the Rust toolchain. From
the project root, run the [model](../examples/spatial-exchange/model.json)
with the [sampling request](../examples/spatial-exchange/request.json).

```sh
cargo build --release --locked -p qspquest-cli
./target/release/qspquest validate docs/examples/spatial-exchange/model.json
./target/release/qspquest run docs/examples/spatial-exchange/model.json \
  docs/examples/spatial-exchange/request.json > exchange.json
```

The layout reports `shape: [2, 2]`. The last axis varies fastest, so
`drug_cell_0` is vascular and `drug_cell_1` is interstitial at the first
position. Concentration has units of mg/(L·m), so each cell contributes its
density times its interval width and category volume to the amount in mg.
The `vascular_amount` reduction sums only vascular cells across positions.
The total stays at 1 mg.

## Fit an exchange rate and check a dose-time derivative

Use a [Python installation built from this source](../installation.md#python).
Run this code from the project root. It creates synthetic observations from the
closed-form solution for the lumped vascular amount. Because diffusion only
redistributes drug within a category, it does not appear in this aggregate.

```python
from copy import deepcopy
from math import exp
import json
from pathlib import Path

from qspquest import CompiledModel, CompiledSensitivities

folder = Path("docs/examples/spatial-exchange")
source = (folder / "model.json").read_text()
run = json.loads((folder / "request.json").read_text())

def q(value, unit):
    return {"value": value, "unit": unit}

model = CompiledModel(source)
forward = CompiledSensitivities(source, ["exchange_rate"])
sensitivity = {
    "schema": "qspquest.sensitivity/v0.1",
    "run": run,
    "with_respect_to": ["exchange_rate"],
    "derivative_absolute_tolerances": {
        "exchange_rate": {
            **{f"drug_cell_{i}": q(1e-10, "(mg/(L.m))/(1/h)") for i in range(4)},
            "drug_reaction_amount": q(1e-10, "mg.h"),
            "drug_boundary_amount": q(1e-10, "mg.h"),
        }
    }
}
truth = 1.6
observations = []
for row, point in enumerate(run["regimen"]["observations"]):
    t = point["time"]["value"]
    vascular = (1 + truth * exp(-(truth + 1) * t)) / (truth + 1)
    observations.append({
        "row": row, "output": "vascular_amount", "value": q(vascular, "mg"),
        "error": {"model": "normal", "additive_sd": q(0.02, "mg"),
                  "proportional_sd": 0.0},
    })
fit = forward.fit({
    "schema": "qspquest.fit/v0.1",
    "problem": {
        "kind": "individual",
        "request": {
            "objective": {"simulation": sensitivity, "observations": observations, "priors": []},
            "bounds": [{"parameter": "exchange_rate", "lower": q(0.1, "1/h"),
                        "upper": q(4, "1/h")}],
            "max_evaluations": 120, "max_iterations": 100, "gradient_tolerance": 1e-5,
        },
    },
})["fit"]
assert fit["status"] == "converged"
estimate = fit["parameters"]["exchange_rate"]["value"]
assert abs(estimate - truth) < 1e-5
print(f"Fitted exchange rate {estimate:.6f} 1/h")

dosed = deepcopy(run)
dosed["regimen"]["administrations"] = [{
    "target": "drug_cell_0", "time": q(0.125, "h"), "amount": q(0.12, "mg"),
    "delivery": {"kind": "bolus"}, "bioavailability": 1.0,
}]
event = model.event_sensitivities(dosed, {
    "dose_time": {"initial": 0.125, "lower": 0.05, "upper": 0.2, "unit": "h",
                  "path": ["regimen", "administrations", 0, "time"]},
})
assert all(abs(x) < 1e-7 for x in event["derivatives"]["dose_time"]["drug_total"]["values"])
first = event["derivatives"]["dose_time"]["vascular_amount"]["values"][0]
assert first > 0
print(f"First vascular dose-time derivative {first:.6f} mg/h")
```

The fitted rate is near 1.6 1/h. Moving the dose later increases sampled
vascular amount because less time has elapsed for transfer. The total amount
after the dose is independent of its timing. Keep observation times away from
perturbed events and preserve the order of infusions, boluses and resets when
using numerical event derivatives. Forward trajectories and fits require
smooth equations. Use first-order transport for a sensitivity-based fit, or
validate a numerical parameter derivative separately if you use a limiter.

See the [spatial model contract](../../spec/model-ir.md#spatial-fields) for
explicit face positions, spherical geometry and signed transport.
