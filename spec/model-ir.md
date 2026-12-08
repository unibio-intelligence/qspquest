# Native model document

`qspquest.model/v0.1` is the JSON representation of the accepted QSPQuest
model language. Its schema version is independent of the package version.
See the [structural schema](schema/model.schema.json), [language](language.md)
and [run/results contract](run-results.md).

## Executable document

The records in `qspquest-core::model` accept:

- `schema`, `model_id`, `description`, `time_unit`;
- parameter name, default quantity, optional unit-bearing inclusive bounds,
  transform, fixed flag, and description;
- numeric covariate name, unit, constant/step interpolation and optional default;
- individual parameter name, expression and optional unit;
- algebraic definition name, expression and optional unit;
- state name, unit, initial quantity or expression, RHS expression, and optional
  dose-amount unit plus a closed scale expression;
- deterministic output name, unit, and closed expression;
- nonnegative-state assertions checked during execution; see [invariants](invariants.md);
- declared stiffness, sparse-Jacobian, gradient and event requirements, checked
  against engine support before compilation; see [requirements](requirements.md).

The complete [synthetic model](../conformance/models/synthetic-one-compartment.json)
has no drug-specific parameters.
The compiler validates units and defaults before returning a `CompiledDocument`.
Bindings contain parameter overrides as quantities. Missing overrides restore
model defaults; each rebinding replaces the previous one rather than patching it.
Derived parameters, initial expressions and dose conversions are recomputed for each binding.
Outputs evaluate from the same binding, state vector, and time as the model.

Identity/log/logit/probit transforms currently constrain parameter domains.
They do not imply an implemented estimation transform. Logit/probit require a
compatible dimensionless quantity strictly between zero and one after unit
conversion; 50 percent is accepted. `fixed` affects only estimation; a
simulation can still override the parameter.

The compiler reserves `time` and the `input_` prefix for expression bindings.
Identifiers are bounded ASCII snake_case. Parameters, covariates, individual
parameters, definitions and states share one unique namespace. Output labels form a separate
namespace, unique within the result: `central = central [mg]` and
`time = time [h]` are valid. Output labels do not introduce expression bindings
or shadow state/parameter/time symbols. References to another output alone
remain unsupported. Each state exposes `input_<state>` in RHS expressions, with
state/time dimensions. Input forcing must appear explicitly in its equation.
Named administration channels remain a planned extension.

The JSON decoder rejects unknown fields and unknown schema versions. The
JSON entry point has a one-million-byte limit. Current state/binding limits and
expression budgets also apply. Output count is 1–1024, with at most one million
compiled output instructions. Output evaluation checks its value budget and
returns no partial result if any output fails.

`CompiledSimulation` is the WASM wrapper used by the browser engine. It accepts a model document once, then quantity overrides
and either a raw-number protocol or a unit-bearing regimen with scalar or
per-state absolute tolerances per simulation. It returns output columns
and exposes output names and units. Use named output columns and their declared units when reading a trajectory.

## Root-triggered events

A JSON model can declare up to 64 `root_events`. Each has a unique `name`,
a declared `output` that defines the guard, a unit-bearing `threshold`, a
`direction` and an `action`. `direction` is `rising` (the output moves from
below the threshold to above it), `falling` (from above to below) or `either`.
A `reset` action names a state `target` and a unit-bearing `value`.
A `bolus` action names a bolus-enabled state `target` without `dosing.lag` and
a nonnegative unit-bearing `amount`; the target's dose `scale` applies. Models
with root events cannot declare `dose_history` or `dose_switches`, because root
doses are not scheduled administrations. To monitor a spatial model, declare an output such as a
field integral or a sampled cell and name it in the guard.

Use BDF with local error control. Each event fires once per run, at the first
crossing in its `direction`. A crossing in the other direction leaves the event
armed. Between scheduled boundaries the guard must be continuous and cross at
an isolated time. At a scheduled boundary, the solver checks the guard after
updating the covariates, after each ordered reset, and after each bolus. A
crossing queues the action until the scheduled changes finish, even if a later
change moves the output back across the threshold. The post row includes the
action. Guards must start each smooth interval on a strict side of their
thresholds. Distinct guards must cross at separate times. Two guards crossing
at once from the same boundary changes, or a guard crossing within the solver step in which another
crosses against its direction, is an error; a root action at a boundary may
fire further guards in turn. Covariate values applied at the run start do not
count as a crossing. Tangencies, and two crossings of one guard within one
solver step, may be missed.

When a continuous crossing is located at a scheduled boundary, the pre row
uses the incoming state and bindings. The engine then updates scheduled bindings,
applies scheduled resets, applies the root action, and applies scheduled
boluses. It records the post row from the resulting state. Simulations with
explicit observations return only the requested times and sides. Root events
reserve event and output budget even if they do not fire. Root declarations
are JSON-only.

## Spatial fields

A JSON model may include a `spatial` object beside `states` and `outputs`.
Supply `axis` for a single axis, or `axes` for a tensor of up to four axes.
An axis is fixed for a compiled model. A different grid changes model identity.

- A continuous axis uses `lower`, `upper`, `cells` and `geometry`. Supply all
  `cells + 1` ordered `faces` as quantities for a nonuniform mesh, or omit
  faces for uniform cells. The grid supports planar cross-sections,
  cylindrical shells with an axial length, and spherical shells. A radial
  axis may start at zero radius with a `no_flux` lower boundary.
  A `cartesian` axis contributes its coordinate interval directly to the
  product measure and can use a non-length coordinate such as time.
- Tensor axes use `kind: continuous` with an `axis` object or
  `kind: categorical` with a `name` and ordered `categories`. Each category
  has a unique `name`. Provide compatible positive `measure` quantities for
  all categories on a weighted axis. Categories without measures have
  dimensionless unit weights. Planar, cylindrical and spherical measures
  already span a volume, so they combine only with categorical axes; a mesh
  with several continuous axes uses `cartesian` geometry on each.
- Fields hold cell-average densities per product measure. Each field lives
  on the declared product grid. Local expressions can refer to field values,
  cell-local definitions, continuous coordinates at cell centers and
  categorical ordinal indices counting from zero. At a tensor boundary, the
  normal coordinate is the face position. Initial values must satisfy the
  scalar initial-expression rules.
- A single conventional axis declares `diffusivity`, `advection`, `lower`
  and `upper` on the field. For a tensor field, put transport under
  `operators`, keyed by axis name. A continuous operator takes the same
  transport fields. A categorical operator takes a list of `transfers`
  with `from`, `to` and a nonnegative first-order `rate` in inverse time.
  Each transfer subtracts its amount from the donor and adds it to the receiver.
- Diffusivity and wall permeability accept nonnegative quantities or
  parameter references with appropriate bounds. Diffusivity also accepts
  `kind: per_cell` with one `values` entry per cell along its axis. Internal
  faces use the two weighted half-cell resistances in series. Storage and
  transport fractions separately scale cell and face measures.
- Boundaries default to `no_flux`. A fixed concentration uses the half-cell
  distance. Robin exchange combines wall and half-cell resistances.
  `exchange` uses a scalar amount state and its fixed volume, with equal and
  opposite flux in the field and compartment equations. `inward_flux`
  prescribes a `density` per face measure and may refer to a named reduction
  for renewal. Advective transport and compartment exchange use separate
  field operators.
- Advection uses `upwind` by default. `scheme: muscl` selects a second-order
  reconstruction with a minmod limiter in smooth interiors. The end cells
  use first-order reconstruction. Positive velocity uses
  `inlet_concentration` at the lower face. Supply
  `upper_inlet_concentration` to admit negative velocity and supply the
  upper inlet. Outflow uses the interior field.
- Sampling emits `FIELD_cell_INDEX` columns. Indexes start at zero and the
  last tensor axis varies fastest. The CLI and Python expose the layout,
  including axis labels, cell centers and ordered columns. Single-axis
  face readouts are named `FIELD_face_INDEX`. Tensor faces are
  named `FIELD_AXIS_line_LINE_face_FACE` and positive in the increasing
  direction. Categorical transfers have
  `FIELD_AXIS_line_LINE_transfer_FROM_TO` flux symbols.
- A `total_unit` adds the volume- or measure-weighted `FIELD_total`.
  `spatial.reductions` add named integrals with `name`, `field` and
  `unit`, optional categorical `select` filters, and an optional
  cell-local `weight`. Use `account: true` with `total_unit` to emit
  cumulative `FIELD_boundary_amount` and `FIELD_reaction_amount`.
  These are signed changes to the field amount. Internal face and category
  transfers cancel from the balance. Scheduled doses and resets are
  represented by the run's pre- and post-event rows.
- A field with `dose_unit` admits doses to `FIELD_cell_INDEX`. The amount is
  divided by the cell's effective storage measure. Use the standard bolus
  and infusion requests. Model states, transport and readouts are checked
  against the runtime budgets before integration.
- Smooth fields can use BDF forward sensitivities and individual fitting.
  The augmented system is subject to the 1,024-state limit. Checked numerical
  sensitivities cover initial-state overrides and scheduled administrations,
  including amounts, times, lags, durations and repeat intervals. Scheduled
  reset and covariate-change times and values are also supported. They reject
  perturbations that cross an observation or reorder events.

## Validation

The decoder rejects unknown fields and unsupported schema versions. Quantities
carry explicit units. Expressions use a closed node set and cannot execute host
Python, Julia, Rust or JavaScript. Parameter names and references must agree.
Compiled models check dimensions, dependencies and declared requirements.
Observation likelihoods and variability belong to explicit fitting requests;
they are not inferred from deterministic output expressions.
