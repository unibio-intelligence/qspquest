# Simulate a threshold event and differentiate a sampled objective

Use a threshold event when an intervention depends on the model trajectory.
Use an adjoint for the gradient of one scalar objective with respect to several
parameters in a smooth model. This tutorial uses two synthetic examples with
analytic answers.

## Setup

From the root of the QSPQuest source checkout, build the CLI using the
[Rust and compiler prerequisites](../installation.md#cli).

```sh
cargo build --release --locked -p qspquest-cli
```

The optional Python step needs the [Python package built from this source](../installation.md#install-from-a-checkout).

## Simulate a threshold reset

The [threshold model](../examples/root-events-and-adjoints/threshold-model.json)
starts at 0 mg and accumulates at 1 mg/h. The event resets the state to 0.1 mg
the first time the amount rises through 0.4 mg (`"direction": "rising"`). The
[run request](../examples/root-events-and-adjoints/threshold-run.json) samples the
trajectory up to 1 h.

```sh
examples=docs/examples/root-events-and-adjoints
./target/release/qspquest run "$examples/threshold-model.json" \
  "$examples/threshold-run.json" > threshold-result.json
```

In the result, `times`, `sides` and `outputs[0].values` are parallel arrays.
Approximate values are shown below.

| Time (h) | Side | Amount (mg) |
| ---: | --- | ---: |
| 0.0 | post | 0.0 |
| 0.2 | post | 0.2 |
| 0.4 | pre | 0.4 |
| 0.4 | post | 0.1 |
| 0.6 | post | 0.3 |
| 0.8 | post | 0.5 |
| 1.0 | post | 0.7 |

At 0.7 h the trajectory crosses the threshold again. The event has already
fired, so the state continues to accumulate. A root is located to solver
accuracy. Use the recorded time and side when reading its before-and-after
values. Explicit observations select only their requested rows.

Put each guard in `root_events` in a JSON model. Name a continuous declared
output, a threshold with compatible units and a `direction`: `rising`,
`falling` or `either`. A reset takes a value in the
target state's units. A bolus takes a nonnegative amount in an eligible dosing
target's dose units; the target cannot declare `dosing.lag`, and the model
cannot use `dose_history` or `dose_switches`. Use `diffsol_bdf` with local
error control. Choose a threshold that starts strictly on one side and crosses
continuously at an isolated time. A scheduled dose or reset that moves the
output across the threshold in the declared direction queues the event at that
time. The action runs after the scheduled changes, even if a later change at
the same time moves the output back across the threshold. Keep distinct guards
separated in time and leave room in the event and output budgets for every
declared guard. See the
[model contract](../../spec/model-ir.md#root-triggered-events).

## Differentiate a sampled objective

The [decay model](../examples/root-events-and-adjoints/decay-model.json) has
concentration `(initial / volume) * exp(-rate * time)`. The
[adjoint request](../examples/root-events-and-adjoints/decay-adjoint.json)
weights concentration at 0, 1 and 2 h by 1, 0.25 and 0.5 h. It selects three
parameters in the order they should appear in the gradient.

```sh
examples=docs/examples/root-events-and-adjoints
./target/release/qspquest adjoint "$examples/decay-model.json" \
  "$examples/decay-adjoint.json" > adjoint-result.json
```

The objective is about 0.928163 mg·h/L. The analytic gradient is approximately
−0.411273 for `rate`, 0.464082 for `initial` and −0.309388 for `volume`.
Each entry's unit is the objective unit divided by the declared parameter unit.
Increasing the rate or volume lowers this objective. Increasing the initial
amount raises it.

After installing the matching Python package, run the same calculation from
the checkout root.

```python
import json
from pathlib import Path

import qspquest

folder = Path("docs/examples/root-events-and-adjoints")
result = qspquest.adjoint(
    (folder / "decay-model.json").read_text(),
    json.loads((folder / "decay-adjoint.json").read_text()),
)
print(result["objective"])
for entry in result["gradient"]:
    print(entry["parameter"], entry["derivative"])
```

Supply fixed observation times in `terms` and leave `run.regimen.samples`
empty. Use smooth dynamics and readouts, constant bindings, and a run free of
scheduled or root-triggered jumps, checkpoints or trajectory invariants.
Built-in `linear_pk` models automatically declare nonnegativity invariants.
The adjoint supports up to 1024 compiled states and 256 selected parameters.
The output budget covers retained forward samples and checkpoints as well as
the objective. For separate gradients of
individual outputs at each time, see [forward sensitivities](../ANALYSIS.md).
