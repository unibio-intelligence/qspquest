# Match pharmacokinetic exposure across regimens or populations

Exposure matching finds a regimen whose predicted pharmacokinetic (PK)
readout reaches a reference value. For example, start with a reference regimen
in one population, then simulate a candidate regimen with another population's
covariates. The procedure applies to dose, route and schedule comparisons
within the model's supported scope.

## Define the match

1. **Choose the exposure target.** Specify the analyte, specimen, unit and
   observation window. A concentration at one time, a trough just before
   redosing, a peak concentration and AUC over an interval answer different
   questions. Record whether the reference value is measured or simulated.
2. **Run the reference regimen.** Use a model, population and observation
   schedule appropriate to the question. Record dose units, administration
   times, and whether observations at events are before or after the event.
3. **Run a trial regimen.** Set the target population's covariates and the
   intended route and schedule. Read the same endpoint in the same units.
4. **Solve and verify.** Adjust the dose or schedule within the feasible range,
   then simulate the resulting regimen and report its residual difference
   from the target. Inspect the full concentration curve and any other
   exposure metrics relevant to the comparison.

For a linear PK model with zero drug at baseline, concentration and AUC
scale proportionally when all doses in a fixed regimen are multiplied by
the same factor. Multiply the trial dose by the ratio of the reference
endpoint to the trial endpoint. This requires a positive trial exposure.
When PK is nonlinear, evaluate candidate doses over a feasible range and look
for an interval bracketing the target. A root finder can refine the result
when the endpoint responds continuously and monotonically over that interval.
Check for multiple solutions when the response is nonmonotonic, and report
when the feasible range cannot attain the target.

## Match a concentration in Python

Use Python 3.10 or later. This synthetic example uses a one-compartment IV
bolus model and matches concentration 12 hours after dosing. Set up a clean
environment, then run the complete example below.

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install qspquest==0.2.0
```

```python
from math import isclose

import qspquest

model = qspquest.CompiledModel("""
model synthetic_exposure_matching
time_unit = h
parameters
  clearance = 0.3 [L/h] log
  volume = 3 [L] log
definitions
  concentration = central / volume
states
  central = 0 [mg]
  auc = 0 [mg.h/L]
dynamics
  d/dt(central) = input_central - clearance * concentration
  d/dt(auc) = concentration
dosing
  central [mg] = 1
outputs
  cp = concentration [mg/L]
  auc = auc [mg.h/L]
end
""")


def exposure(dose_mg, clearance_l_per_h, volume_l):
    request = qspquest.run_request(
        end=12, times=[12], time_unit="h", side="post",
        administrations=[qspquest.bolus("central", dose_mg, "mg", at=0, time_unit="h")],
        parameters={
            "clearance": qspquest.quantity(clearance_l_per_h, "L/h"),
            "volume": qspquest.quantity(volume_l, "L"),
        },
        rtol=1e-10, atol=1e-11,
    )
    outputs = {column["name"]: column for column in model.run(request)["outputs"]}
    return outputs["cp"]["values"][0], outputs["auc"]["values"][0]


reference_c12, reference_auc = exposure(6, clearance_l_per_h=0.3, volume_l=3)
trial_c12, _ = exposure(6, clearance_l_per_h=0.6, volume_l=4)
matched_dose = 6 * reference_c12 / trial_c12
matched_c12, matched_auc = exposure(matched_dose, clearance_l_per_h=0.6, volume_l=4)
assert isclose(matched_c12, reference_c12, rel_tol=1e-7)

print(f"Reference C(12 h): {reference_c12:.4f} mg/L")
print(f"Trial C(12 h):     {trial_c12:.4f} mg/L")
print(f"Matched dose:     {matched_dose:.4f} mg")
print(f"Matched C(12 h):  {matched_c12:.4f} mg/L")
print(f"AUC ratio:        {matched_auc / reference_auc:.3f}")
```

The reference and matched concentrations are both **0.6024 mg/L**. The
second scenario needs approximately **14.58 mg** to get there. Its AUC over
the first 12 hours is approximately **1.45 times** the reference AUC because
the two concentration curves differ before they reach the same target.

## Extend the comparison to a population

Run the same candidate regimen over a representative collection of covariates
and parameter draws. Choose the population objective before solving, such as
matching the median AUC or reaching a concentration target in a prespecified
fraction of subjects. Compare dose candidates over the same draws, include
the variability supported by the model, and report the exposure distribution
and how the result changes under plausible model assumptions. A matched PK
readout alone speaks to exposure. Clinical interpretation also depends on
the exposure–response relationship, model evidence, and safety constraints.
