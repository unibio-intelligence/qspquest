# Bridge an IV titration regimen across populations

Can a titration schedule from one population give similar exposure in another?
Use QSPQuest to compare the same two schedules across synthetic body-weight
distributions, then map one schedule to a median exposure target. The question
comes from the donanemab titration study, which compared how an existing
regimen performed in virtual Japanese and non-Japanese populations. All
parameters, doses, and cohorts in this tutorial are synthetic. [Uenaka et al.](https://doi.org/10.1002/jcph.70297)

## Run the example

From the QSPQuest checkout, use Python 3.10 or later with QSPQuest 0.2.1.

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install qspquest==0.2.1
python docs/examples/population_bridging.py
```

The [script](../examples/population_bridging.py) runs a [one-compartment IV
model](../examples/synthetic_population_bridging.qsp). The model tracks the drug
amount and integrates serum concentration to obtain area under the curve
(AUC). It uses clearance proportional to `(weight / 80 kg)^0.75` and
distribution volume proportional to `weight / 80 kg`.

## Transfer each regimen before changing it

Use the same clearance multipliers in both groups to isolate the influence
of the different weight grids. Each weight is paired with each of the
three clearance multipliers (0.8, 1.0, and 1.25), giving 15 equally weighted
profiles per cohort.

| Cohort | Body weights (kg) |
| --- | --- |
| Reference | 64, 72, 80, 88, 96 |
| Target | 35, 41, 47, 53, 59 |

Give four six-hour infusions on days 0, 7, 14 and 21. The standard schedule
gives 10, 10, 10 and 24 mg. The shifted schedule moves 5 mg from the first
infusion to the third. Both deliver 54 mg by the end of the study window.

Read each profile's day-28 AUC, first end-of-infusion concentration, and
maximum end-of-infusion concentration. The concentrations increase during
each infusion and decrease between them in this example. Take the median
of each individual readout across the cohort.

## Map the schedule to an AUC target

With the shifted schedule, the target cohort's median 28-day AUC is
59.962 mg·day/L versus 39.149 mg·day/L in the reference cohort. Choose the
reference median as the exposure target. The PK model is linear in dose at
fixed covariates and infusion times, so multiplying every dose by the same
factor also multiplies every individual AUC and the cohort median by that
factor.

```text
dose multiplier = reference median AUC / target median AUC at the original doses
                ≈ 39.149 / 59.962 ≈ 0.65290
```

Multiply the four doses by the unrounded factor and simulate the target
cohort again.

| Cohort and regimen | Median AUC₀–₂₈ (mg·day/L) | Median first peak (mg/L) | Median overall peak (mg/L) |
| --- | ---: | ---: | ---: |
| Reference, standard | 39.263 | 1.626 | 4.426 |
| Reference, shifted | 39.149 | 0.813 | 4.614 |
| Target, standard | 60.212 | 2.757 | 7.310 |
| Target, shifted | 59.962 | 1.379 | 7.578 |
| Target, AUC matched | 39.149 | 0.900 | 4.947 |

The matched target cohort still has a median first peak about **11% higher**
than the reference shifted cohort. Overall peak is about **7% higher**.
Weight affects clearance and volume by different amounts, so the same dose
factor has different implications for a cumulative exposure target and a
peak target. The comparison applies to the chosen 28-day window and
equally weighted profiles.

To isolate the contribution of the weight grids, replace `TARGET_WEIGHTS`
with `REFERENCE_WEIGHTS` and rerun. The transferred schedules now produce
identical summaries in both cohorts, and the dose multiplier is 1.
