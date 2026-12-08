# Simulate radial tissue exposure after a bolus

Follow a synthetic drug dose from a well-mixed plasma compartment into concentric tissue shells. The plasma amount and radial concentration profile evolve together. The model uses a cylindrical axis, a bidirectional exchange boundary at the inner radius, and a sealed outer face. With no clearance or tissue reaction, the total drug stays at the administered amount.

## Run the model

Use a Rust toolchain supported by the [build guide](../installation.md). From the project root, run the [model](../examples/radial-tissue-exposure/model.json) and its [bolus request](../examples/radial-tissue-exposure/request.json).

```sh
cargo build --release --locked -p qspquest-cli
./target/release/qspquest validate docs/examples/radial-tissue-exposure/model.json
./target/release/qspquest run docs/examples/radial-tissue-exposure/model.json \
  docs/examples/radial-tissue-exposure/request.json > radial-exposure.json
```

Validation reports 12 cell centers between radii of 1 and 5 mm. The result contains concentration profiles in mg/L, flux at the inner face in µg/h and amounts in µg. A positive `inner_flux` moves drug from plasma into tissue. The `tissue_total` output sums the amount with each shell's volume. The `system_amount` output adds the plasma amount.

## Read the profile in Python

Use a [Python installation built from this source](../installation.md#python). From the project root, run the following code. It finds inner and outer columns by their position in the spatial layout.

```python
from pathlib import Path

from qspquest import CompiledModel

folder = Path("docs/examples/radial-tissue-exposure")
model = CompiledModel((folder / "model.json").read_text())
result = model.run((folder / "request.json").read_text())
field = model.spatial_layout["fields"][0]
output = {column["name"]: column["values"] for column in result["outputs"]}
inner, outer = field["columns"][0], field["columns"][-1]
print("Time (h)  Side   Plasma     Inner      Outer      Total (ug)")
for i, (time, side) in enumerate(zip(result["times"], result["sides"])):
    plasma = output["plasma_concentration"][i]
    total = output["system_amount"][i]
    print(f"{time:>8g}  {side:>4}   {plasma:.6f}   "
          f"{output[inner][i]:.6f}   {output[outer][i]:.6f}   {total:.6f}")
```

The plasma, inner and outer columns are all in mg/L. The time-zero `pre` row has zero drug. The `post` row has 1.666667 mg/L in plasma, zero in the tissue and 1 µg in the system. At 4 h the innermost shell is near 0.499 mg/L and the outermost is near 0.057 mg/L. By 96 h the concentrations are close to the well-mixed equilibrium of 0.474 mg/L. The total stays at 1 µg to solver precision.

## Change the experiment

- Change the dose in the request to compare exposures. Target `plasma_amount`, which carries the dosing declaration. The field exchanges drug through its inner boundary.
- Change `permeability` in the model to change the rate of transfer across the wall. If you change the plasma volume, update both the exchange volume and the `plasma_concentration` expression.
- Refine `axis.cells` to compare profiles. The concentrations are cell averages, so compare them at the recorded radii. Shell volumes grow with radius, so use `tissue_total` to calculate amount.
- Expect a gradient shortly after the dose. The small geometry and drug quantities are synthetic and chosen to illustrate transport and mass balance.

For diffusion with a held concentration, use the [reacting slab tutorial](spatial-diffusion.md). The [spatial model contract](../../spec/model-ir.md#spatial-fields) describes the supported geometry and boundaries.
