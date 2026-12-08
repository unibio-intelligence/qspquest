# Simulate diffusion in one dimension

This example computes a drug concentration profile through a synthetic reacting slab. The surface touches a reservoir held at 1 mg/L, the opposite face is sealed, and drug is consumed by a first-order reaction. The same run produces cell-average concentrations and the total amount inside the slab.

## Run from the project checkout

Use a Rust toolchain supported by the [build guide](../installation.md). From the project root, run the [model](../examples/spatial-diffusion/model.json) and its [request](../examples/spatial-diffusion/request.json).

```sh
cargo build --release --locked -p qspquest-cli
./target/release/qspquest validate docs/examples/spatial-diffusion/model.json
./target/release/qspquest run docs/examples/spatial-diffusion/model.json docs/examples/spatial-diffusion/request.json > profile.json
```

The model and request are complete. The validation response includes `spatial_layout` with face positions, cell centers, and the output column for each cell. Its `states` value counts the states declared in the model, and `compiled_states` counts the solver states after each field is discretized into cells. The simulation output uses the ordinary QSPQuest times, sides and named output columns. The depth range is 0 to 200 µm. The 40 concentrations run from the sealed wall to the reservoir, in order. At 60 min the sealed wall is near 0.27 mg/L and the cell next to the reservoir is near 0.98 mg/L. `drug_total` reports the volume integral in ng, using the declared cross-section of 1 mm².

A Python installation built from this source can run the same input:

```python
from pathlib import Path

from qspquest import CompiledModel

folder = Path("docs/examples/spatial-diffusion")
model = CompiledModel((folder / "model.json").read_text())
result = model.run((folder / "request.json").read_text())
field = model.spatial_layout["fields"][0]
columns = {column["name"]: column["values"] for column in result["outputs"]}
profile = [columns[name][-1] for name in field["columns"]]
print(profile[0], profile[-1], field["unit"])
```

## Change the model

- Change `axis.cells` to refine the spatial discretization. The numerical result and model identity can change. Use a new simulation result when comparing grids.
- Change `diffusivity` using a length-squared per time unit, and use a concentration per time unit for `reaction`. A field symbol in a local expression refers to the current cell.
- Specify both boundary conditions when both ends exchange drug. An omitted end is sealed. A Robin boundary uses a concentration driver and a permeability in length per time, with film resistance and the cell's half-width resistance in series.
- For a cylindrical axis, provide an axial length. The compiler weights the field by the shell volume and uses the face areas at the declared radii. Storage and transport fractions can be supplied separately.
- Use a scalar model state for a scheduled dose or infusion. A prescribed concentration can drive a boundary. An exchange boundary couples a field to a scalar amount state at a specified fixed volume and applies the same flux with the opposite sign to the scalar state. The slab uses a fixed uniform grid and scheduled scalar events. Use explicit face positions for a nonuniform axis. Add an advection velocity and inlet concentrations to use upwind or limited transport. Spatial declarations are written in model JSON.

To couple a scheduled dose to a cylindrical tissue field, follow the [radial tissue exposure tutorial](radial-tissue-exposure.md).
For a tensor grid and parameter estimation, use [spatial exchange and fitting](spatial-exchange.md).

See [the model contract](../../spec/model-ir.md) and the [run and result contract](../../spec/run-results.md) for complete input and output semantics.
