"""Compare and match synthetic IV titration regimens across two covariate grids."""

from itertools import product
from math import exp, expm1, isclose
from pathlib import Path
from statistics import median

import qspquest

MODEL_FILE = Path(__file__).with_name("synthetic_population_bridging.qsp")
REFERENCE_WEIGHTS = (64, 72, 80, 88, 96)
TARGET_WEIGHTS = (35, 41, 47, 53, 59)
CLEARANCE_MULTIPLIERS = (0.8, 1.0, 1.25)
DOSE_DAYS = (0, 7, 14, 21)
INFUSION_DAYS = 0.25
END_DAY = 28
SAMPLE_DAYS = [day + INFUSION_DAYS for day in DOSE_DAYS] + [END_DAY]
STANDARD = (10, 10, 10, 24)
SHIFTED = (5, 10, 15, 24)


def member_readouts(model, weight, multiplier, amounts):
    administrations = [
        qspquest.infusion("central", amount, "mg", at=day, duration=INFUSION_DAYS, time_unit="d")
        for day, amount in zip(DOSE_DAYS, amounts, strict=True)
    ]
    request = qspquest.run_request(
        end=END_DAY, times=SAMPLE_DAYS, time_unit="d", administrations=administrations,
        rtol=1e-10, atol=1e-12,
    )
    request["regimen"]["covariates"] = {
        "body_weight": qspquest.quantity(weight, "kg"),
        "clearance_multiplier": qspquest.quantity(multiplier, "1"),
    }
    result = model.run(request)
    output = {column["name"]: column for column in result["outputs"]}
    if output["auc"]["unit"] != "mg.d/L" or output["concentration"]["unit"] != "mg/L":
        raise RuntimeError("Unexpected concentration or exposure units")
    concentrations = output["concentration"]["values"]
    return output["auc"]["values"][-1], concentrations[0], max(concentrations[:-1])


def cohort_readouts(model, weights, amounts):
    readouts = [
        member_readouts(model, weight, multiplier, amounts)
        for weight, multiplier in product(weights, CLEARANCE_MULTIPLIERS)
    ]
    return tuple(median(column) for column in zip(*readouts, strict=True))


def exact_readouts(weight, multiplier, amounts):
    # For a linear one-compartment model, sum each completed infusion's
    # concentration and recover AUC at day 28 by mass balance.
    volume = 6 * weight / 80
    clearance = 1.2 * (weight / 80)**0.75 * multiplier
    elimination = clearance / volume
    infusion_fraction = -expm1(-elimination * INFUSION_DAYS)

    def concentration(day):
        return sum(
            amount * infusion_fraction / (INFUSION_DAYS * clearance)
            * exp(-elimination * (day - start - INFUSION_DAYS))
            for start, amount in zip(DOSE_DAYS, amounts, strict=True)
            if start + INFUSION_DAYS <= day
        )

    auc = (sum(amounts) - volume * concentration(END_DAY)) / clearance
    return auc, concentration(SAMPLE_DAYS[0]), max(map(concentration, SAMPLE_DAYS[:-1]))


def verify(model, cases):
    for weights, amounts in cases:
        for weight, multiplier in product(weights, CLEARANCE_MULTIPLIERS):
            numerical = member_readouts(model, weight, multiplier, amounts)
            analytic = exact_readouts(weight, multiplier, amounts)
            if any(not isclose(a, b, rel_tol=1e-8, abs_tol=1e-9)
                   for a, b in zip(numerical, analytic, strict=True)):
                raise RuntimeError(f"Native and analytic readouts differ for {weight} kg, {multiplier:g}")


def main():
    model = qspquest.CompiledModel(MODEL_FILE.read_text(encoding="utf-8"))
    cases = [
        ("Reference, standard", REFERENCE_WEIGHTS, STANDARD),
        ("Reference, shifted", REFERENCE_WEIGHTS, SHIFTED),
        ("Target, standard", TARGET_WEIGHTS, STANDARD),
        ("Target, shifted", TARGET_WEIGHTS, SHIFTED),
    ]
    rows = [(label, cohort_readouts(model, weights, doses)) for label, weights, doses in cases]
    reference_auc = rows[1][1][0]
    unscaled_auc = rows[3][1][0]
    scale = reference_auc / unscaled_auc
    matched_doses = tuple(amount * scale for amount in SHIFTED)
    matched = cohort_readouts(model, TARGET_WEIGHTS, matched_doses)
    if not isclose(matched[0], reference_auc, rel_tol=1e-8):
        raise RuntimeError("Mapped regimen missed the reference median AUC")

    rows.append(("Target, AUC matched", matched))
    print(f"{'Cohort and regimen':<22} {'AUC0–28':>10} {'First peak':>11} {'Overall peak':>13}")
    for label, (auc, first_peak, peak) in rows:
        print(f"{label:<22} {auc:10.3f} {first_peak:11.3f} {peak:13.3f}")
    print(f"Target shifted schedule multiplier: {scale:.5f}")
    print("Mapped dose amounts (mg):", ", ".join(f"{amount:.3f}" for amount in matched_doses))
    verify(model, [(weights, doses) for _, weights, doses in cases] + [(TARGET_WEIGHTS, matched_doses)])
    print("Native readouts agree with the analytic infusion reference.")


if __name__ == "__main__":
    main()
