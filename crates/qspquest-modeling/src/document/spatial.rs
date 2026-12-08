mod topology;
use self::topology::{Coordinate, MeshAxis, Topology};
use super::{identifier, invalid, CompiledDocument};
use qspquest_core::{
    expression::{Binary, Compare, Expr, Function},
    identity::canonical_hash,
    model::{Definition, Dosing, Initial, ModelDocument, Output, Quantity, State, Transform},
    spatial::{
        Advection, AdvectionScheme, Axis, AxisOperator, Boundary, CellDiffusivity, Coefficient,
        Diffusivity, Field, FieldLayout, Geometry, Spatial, SpatialLayout,
    },
    units::Unit,
    Error, ErrorCode,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    f64::consts::PI,
    sync::Arc,
};

const MAX_CELLS: usize = 1024;
const MAX_STATES: usize = crate::runtime::MAX_PRIMAL_STATES;
const MAX_DEFINITIONS: usize = 4096;
const MAX_OUTPUTS: usize = 1024;

fn at(path: &str, message: impl Into<String>) -> Error {
    let mut error = invalid(message);
    error.expression = Some(path.into());
    error
}

fn quantity(value: f64, unit: &str) -> Expr {
    Expr::Quantity {
        quantity: Quantity {
            value,
            unit: unit.into(),
        },
    }
}

fn value_in(source: &Quantity, target: &str, path: &str) -> Result<f64, Error> {
    Unit::parse(&source.unit)
        .and_then(|source_unit| source_unit.convert(source.value, Unit::parse(target)?))
        .map_err(|mut error| {
            error.expression = Some(path.into());
            error
        })
}

struct Grid {
    layout: SpatialLayout,
    face_measures: Vec<f64>,
    cell_measures: Vec<f64>,
    centers: Vec<f64>,
    widths: Vec<f64>,
    coordinate_unit: String,
    face_unit: String,
    cell_unit: String,
}

impl Grid {
    fn new(axis: &Axis) -> Result<Self, Error> {
        let path = "spatial.axis";
        if !identifier(&axis.name) || axis.name.starts_with("input_") {
            return Err(at(path, "axis name must be a valid model identifier"));
        }
        if !(1..=MAX_CELLS).contains(&axis.cells) {
            return Err(at(path, format!("cell count must be in 1..={MAX_CELLS}")));
        }
        let coordinate_unit = if axis.geometry == Geometry::Cartesian {
            axis.lower.unit.as_str()
        } else {
            "m"
        };
        let lo = value_in(&axis.lower, coordinate_unit, path)?;
        let hi = value_in(&axis.upper, coordinate_unit, path)?;
        let spacing_m = (hi - lo) / axis.cells as f64;
        if !spacing_m.is_finite() || spacing_m <= 0.0 {
            return Err(at(path, "axis requires finite increasing bounds"));
        }
        let faces: Vec<_> = if axis.faces.is_empty() {
            (0..axis.cells)
                .map(|i| lo + spacing_m * i as f64)
                .chain([hi])
                .collect()
        } else {
            if axis.faces.len() != axis.cells + 1 {
                return Err(at(path, "explicit grid needs cells + 1 faces"));
            }
            let mut positions = axis
                .faces
                .iter()
                .map(|coordinate| value_in(coordinate, coordinate_unit, path))
                .collect::<Result<Vec<_>, _>>()?;
            // Mixed unit spellings may differ by a few floating-point roundoff bits.
            let near = |a: f64, b: f64| (a - b).abs() <= 4.0 * f64::EPSILON * a.abs().max(b.abs());
            if !near(positions[0], lo) || !near(positions[axis.cells], hi) {
                return Err(at(
                    path,
                    "first and last faces must equal the declared axis bounds",
                ));
            }
            positions[0] = lo;
            positions[axis.cells] = hi;
            positions
        };
        let widths = if axis.faces.is_empty() {
            vec![spacing_m; axis.cells]
        } else {
            faces.windows(2).map(|pair| pair[1] - pair[0]).collect()
        };
        let centers: Vec<_> = faces
            .windows(2)
            .map(|w| w[0] + (w[1] - w[0]) / 2.0)
            .collect();
        if !centers
            .iter()
            .zip(faces.windows(2))
            .all(|(c, w)| w[0] < *c && *c < w[1])
        {
            return Err(at(
                path,
                "cell faces must increase and contain representable centers",
            ));
        }
        let (face_measures, cell_measures, face_unit, cell_unit): (Vec<_>, Vec<_>, &str, &str) =
            match &axis.geometry {
                Geometry::Cartesian => {
                    (vec![1.0; faces.len()], widths.clone(), "1", coordinate_unit)
                }
                Geometry::Planar { cross_section } => {
                    let area = value_in(cross_section, "m2", path)?;
                    if area <= 0.0 {
                        return Err(at(path, "planar cross-section must be positive"));
                    }
                    (
                        vec![area; faces.len()],
                        widths.iter().map(|width| area * width).collect(),
                        "m2",
                        "m3",
                    )
                }
                Geometry::Cylindrical { axial_length } => {
                    let length = value_in(axial_length, "m", path)?;
                    if lo < 0.0 || length <= 0.0 {
                        return Err(at(
                            path,
                            "cylinder requires a nonnegative radius and positive axial length",
                        ));
                    }
                    (
                        faces.iter().map(|r| 2.0 * PI * r * length).collect(),
                        faces
                            .windows(2)
                            .zip(&widths)
                            .map(|(w, width)| PI * (w[1] + w[0]) * width * length)
                            .collect(),
                        "m2",
                        "m3",
                    )
                }
                Geometry::Spherical => {
                    if lo < 0.0 {
                        return Err(at(path, "sphere requires a nonnegative radius"));
                    }
                    (
                        faces.iter().map(|r| 4.0 * PI * r * r).collect(),
                        faces
                            .windows(2)
                            .zip(&widths)
                            .map(|(w, width)| {
                                4.0 * PI / 3.0 * width * (w[0] * w[0] + w[0] * w[1] + w[1] * w[1])
                            })
                            .collect(),
                        "m2",
                        "m3",
                    )
                }
            };
        if face_measures
            .iter()
            .any(|area| !area.is_finite() || *area < 0.0)
            || cell_measures
                .iter()
                .any(|volume| !volume.is_finite() || *volume <= 0.0)
        {
            return Err(at(
                path,
                "grid areas and volumes are outside the representable range",
            ));
        }
        let coordinate_basis = Unit::parse(coordinate_unit)?;
        let length = Unit::parse(&axis.lower.unit)?;
        let to_axis = |values: Vec<f64>| {
            values
                .into_iter()
                .map(|x| coordinate_basis.convert(x, length))
                .collect::<Result<_, _>>()
        };
        Ok(Self {
            layout: SpatialLayout {
                axis: axis.name.clone(),
                length_unit: axis.lower.unit.clone(),
                faces: to_axis(faces)?,
                centers: to_axis(centers.clone())?,
                fields: Vec::new(),
                axes: Vec::new(),
                shape: Vec::new(),
            },
            face_measures,
            cell_measures,
            centers: centers,
            widths,
            coordinate_unit: coordinate_unit.into(),
            face_unit: face_unit.into(),
            cell_unit: cell_unit.into(),
        })
    }
}

fn coefficient(
    input: &Coefficient,
    unit: &str,
    document: &ModelDocument,
    path: &str,
    nonnegative: bool,
) -> Result<Expr, Error> {
    match input {
        Coefficient::Quantity { quantity: q } => {
            let value = value_in(q, unit, path)?;
            if nonnegative && value < 0.0 {
                return Err(at(path, "transport coefficients must be nonnegative"));
            }
            Ok(quantity(value, unit))
        }
        Coefficient::Parameter { name } => {
            let parameter = document
                .parameters
                .iter()
                .find(|p| p.name == *name)
                .ok_or_else(|| at(path, format!("unknown transport parameter {name}")))?;
            let default = value_in(&parameter.default, unit, path)?;
            if nonnegative && default < 0.0 {
                return Err(at(
                    path,
                    "transport coefficient default must be nonnegative",
                ));
            }
            let valid_domain = match parameter.bounds.as_ref() {
                Some([lo, _]) => value_in(lo, unit, path)? >= 0.0,
                None => parameter.transform == Transform::Log,
            };
            if nonnegative && !valid_domain {
                return Err(at(
                    path,
                    "transport parameter requires nonnegative bounds or a log transform",
                ));
            }
            Ok(Expr::symbol(name))
        }
    }
}

fn strictly_positive(coefficient: &Expr, model: &ModelDocument) -> bool {
    match coefficient {
        Expr::Quantity { quantity } => quantity.value > 0.0,
        Expr::Symbol { name } => model
            .parameters
            .iter()
            .find(|parameter| &parameter.name == name)
            .is_some_and(|parameter| {
                parameter.transform == Transform::Log
                    || parameter
                        .bounds
                        .as_ref()
                        .is_some_and(|[lower, _]| lower.value > 0.0)
            }),
        _ => false,
    }
}

fn boundary_flux(
    boundary: &Boundary,
    face: Face<'_>,
    diffusivity: &Expr,
    concentration_difference: impl FnOnce(&Expr) -> Expr,
    local: impl Fn(&Expr) -> Expr,
    is_lower: bool,
    document: &ModelDocument,
    path: &str,
) -> Result<Option<Expr>, Error> {
    let (concentration, permeability) = match boundary {
        Boundary::NoFlux => return Ok(None),
        Boundary::InwardFlux { density } => {
            return Ok(Some(Expr::binary(
                Binary::Multiply,
                quantity(
                    if is_lower { face.area } else { -face.area },
                    face.area_unit,
                ),
                local(density),
            )));
        }
        Boundary::FixedConcentration { concentration } => (concentration.clone(), None),
        Boundary::Robin {
            concentration,
            permeability,
        } => (concentration.clone(), Some(permeability)),
        Boundary::Exchange {
            compartment,
            volume,
            permeability,
        } => {
            let volume = value_in(volume, "m3", path)?;
            if volume <= 0.0 {
                return Err(at(path, "exchange compartment volume must be positive"));
            }
            (
                Expr::binary(
                    Binary::Divide,
                    Expr::symbol(compartment),
                    quantity(volume, "m3"),
                ),
                Some(permeability),
            )
        }
    };
    let velocity_unit = format!("({})/s", face.coordinate_unit);
    let diffusion_unit = format!("({})2/s", face.coordinate_unit);
    let half_spacing = quantity(face.half_spacing, face.coordinate_unit);
    let conductance = if let Some(permeability) = permeability {
        let velocity = coefficient(permeability, &velocity_unit, document, path, true)?;
        // Wall and half-cell resistances in series. The guard covers D = P = 0.
        let denominator = Expr::binary(
            Binary::Add,
            diffusivity.clone(),
            Expr::binary(Binary::Multiply, velocity.clone(), half_spacing),
        );
        let positive =
            strictly_positive(diffusivity, document) || strictly_positive(&velocity, document);
        let numerator = Expr::binary(Binary::Multiply, diffusivity.clone(), velocity);
        if positive {
            Expr::binary(Binary::Divide, numerator, denominator)
        } else {
            quotient_or_zero(numerator, denominator, &velocity_unit, &diffusion_unit)
        }
    } else {
        Expr::binary(Binary::Divide, diffusivity.clone(), half_spacing)
    };
    Ok(Some(Expr::binary(
        Binary::Multiply,
        Expr::binary(
            Binary::Multiply,
            quantity(face.area, face.area_unit),
            conductance,
        ),
        concentration_difference(&local(&concentration)),
    )))
}

fn quotient_or_zero(numerator: Expr, denominator: Expr, unit: &str, zero_unit: &str) -> Expr {
    Expr::conditional(
        Expr::Compare {
            operator: Compare::Eq,
            arguments: Box::new([denominator.clone(), quantity(0.0, zero_unit)]),
        },
        quantity(0.0, unit),
        Expr::binary(Binary::Divide, numerator, denominator),
    )
}

fn diffusive_conductance(
    left: &Expr,
    right: &Expr,
    left_width: f64,
    right_width: f64,
    unit: &str,
    model: &ModelDocument,
) -> Expr {
    if left == right {
        return Expr::binary(
            Binary::Divide,
            left.clone(),
            quantity((left_width + right_width) / 2.0, unit),
        );
    }
    // The two distances from the face to the adjacent cell centers give two
    // resistances in series. Multiplying through by D_l D_r handles either zero.
    let denominator = Expr::binary(
        Binary::Add,
        Expr::binary(
            Binary::Multiply,
            right.clone(),
            quantity(left_width / 2.0, unit),
        ),
        Expr::binary(
            Binary::Multiply,
            left.clone(),
            quantity(right_width / 2.0, unit),
        ),
    );
    let numerator = Expr::binary(Binary::Multiply, left.clone(), right.clone());
    if strictly_positive(left, model) || strictly_positive(right, model) {
        Expr::binary(Binary::Divide, numerator, denominator)
    } else {
        quotient_or_zero(
            numerator,
            denominator,
            &format!("({unit})/s"),
            &format!("({unit})3/s"),
        )
    }
}

fn reconstructed(
    cell: &impl Fn(usize) -> Expr,
    grid: &Grid,
    index: usize,
    direction: f64,
    scheme: AdvectionScheme,
) -> Expr {
    let center = cell(index);
    if scheme == AdvectionScheme::Upwind || index == 0 || index + 1 == grid.centers.len() {
        return center;
    }
    let gradient = |left, right| {
        Expr::binary(
            Binary::Divide,
            Expr::binary(Binary::Subtract, cell(right), cell(left)),
            quantity(
                grid.centers[right] - grid.centers[left],
                &grid.coordinate_unit,
            ),
        )
    };
    let a = gradient(index - 1, index);
    let b = gradient(index, index + 1);
    let zero = |slope: Expr| Expr::binary(Binary::Multiply, Expr::number(0.0), slope);
    // minmod(a, b) = max(0, min(a,b)) + min(0, max(a,b)).
    let limited = Expr::binary(
        Binary::Add,
        Expr::call(
            Function::Max,
            vec![
                zero(a.clone()),
                Expr::call(Function::Min, vec![a.clone(), b.clone()]),
            ],
        ),
        Expr::call(
            Function::Min,
            vec![zero(b.clone()), Expr::call(Function::Max, vec![a, b])],
        ),
    );
    Expr::binary(
        Binary::Add,
        center,
        Expr::binary(
            Binary::Multiply,
            quantity(direction * grid.widths[index] / 2.0, &grid.coordinate_unit),
            limited,
        ),
    )
}

fn advective_flux(
    flow: &Advection,
    velocity: &Expr,
    area: (f64, &str),
    face: usize,
    cell: &impl Fn(usize) -> Expr,
    grid: &Grid,
    local: impl Fn(&Expr) -> Expr,
) -> Expr {
    let count = grid.centers.len();
    let from_left = if face == 0 {
        local(&flow.inlet_concentration)
    } else {
        reconstructed(cell, grid, face - 1, 1.0, flow.scheme)
    };
    let upstream = if let Some(inlet) = &flow.upper_inlet_concentration {
        let from_right = if face == count {
            local(inlet)
        } else {
            reconstructed(cell, grid, face, -1.0, flow.scheme)
        };
        Expr::conditional(
            Expr::Compare {
                operator: Compare::Ge,
                arguments: Box::new([
                    velocity.clone(),
                    quantity(0.0, &format!("({})/s", grid.coordinate_unit)),
                ]),
            },
            from_left,
            from_right,
        )
    } else {
        from_left
    };
    Expr::binary(
        Binary::Multiply,
        Expr::binary(Binary::Multiply, quantity(area.0, area.1), velocity.clone()),
        upstream,
    )
}

fn cell_name(name: &str, cell: usize) -> String {
    format!("{name}_cell_{cell}")
}

fn local_expr(
    source: &Expr,
    names: &BTreeSet<&str>,
    coordinates: &[Coordinate<'_>],
    cell: usize,
) -> Expr {
    let visit = |value: &Expr| local_expr(value, names, coordinates, cell);
    match source {
        Expr::Symbol { name } => {
            if let Some(coord) = coordinates.iter().find(|coord| coord.name == name) {
                quantity(coord.position, coord.unit)
            } else if names.contains(name.as_str()) {
                Expr::symbol(cell_name(name, cell))
            } else {
                source.clone()
            }
        }
        Expr::Unary {
            operator,
            arguments,
        } => Expr::Unary {
            operator: *operator,
            arguments: Box::new([visit(&arguments[0])]),
        },
        Expr::Binary {
            operator,
            arguments,
        } => Expr::binary(*operator, visit(&arguments[0]), visit(&arguments[1])),
        Expr::Compare {
            operator,
            arguments,
        } => Expr::Compare {
            operator: *operator,
            arguments: Box::new([visit(&arguments[0]), visit(&arguments[1])]),
        },
        Expr::Boolean {
            operator,
            arguments,
        } => Expr::Boolean {
            operator: *operator,
            arguments: arguments.iter().map(visit).collect(),
        },
        Expr::Call { name, arguments } => Expr::call(*name, arguments.iter().map(visit).collect()),
        Expr::Conditional { arguments } => Expr::conditional(
            visit(&arguments[0]),
            visit(&arguments[1]),
            visit(&arguments[2]),
        ),
        _ => source.clone(),
    }
}

fn sum(values: &[Expr]) -> Expr {
    if values.len() == 1 {
        values[0].clone()
    } else {
        let (a, b) = values.split_at(values.len() / 2);
        Expr::binary(Binary::Add, sum(a), sum(b))
    }
}

fn validate_source<'a>(
    document: &ModelDocument,
    spatial: &'a Spatial,
    mesh: &Topology,
) -> Result<BTreeSet<&'a str>, Error> {
    let cells = mesh.count;
    let fields = spatial.fields.len();
    if fields == 0
        || fields
            .saturating_mul(cells)
            .saturating_add(document.states.len())
            > MAX_STATES
    {
        return Err(at(
            "spatial.fields",
            "spatial model requires fields within the expansion budget",
        ));
    }
    // Each field needs up to one definition per face plus grouped integral terms.
    let totals = spatial
        .fields
        .iter()
        .filter(|f| f.total_unit.is_some())
        .count();
    let profiles = spatial.fields.iter().filter(|f| f.sample).count();
    let line_faces: usize = mesh
        .axes
        .iter()
        .map(|axis| {
            if matches!(axis, MeshAxis::Continuous(_)) {
                cells + cells / axis.len()
            } else {
                0
            }
        })
        .sum();
    let categorized_transfers = spatial
        .fields
        .iter()
        .flat_map(|field| &field.operators)
        .filter_map(|(name, op)| match op {
            AxisOperator::Categorical { transfers } => mesh
                .axes
                .iter()
                .find(|axis| axis.name() == name)
                .map(|axis| transfers.len().saturating_mul(cells / axis.len())),
            _ => None,
        })
        .fold(0, usize::saturating_add);
    let accounting = spatial.fields.iter().filter(|f| f.account).count();
    let definitions = line_faces
        .saturating_mul(fields)
        .saturating_add(categorized_transfers)
        .saturating_add((cells.div_ceil(24) + 1) * (totals + spatial.reductions.len()))
        .saturating_add(accounting * (3 * cells.div_ceil(24) + 2))
        + spatial.local_definitions.len().saturating_mul(cells);
    if definitions.saturating_add(document.definitions.len()) > MAX_DEFINITIONS
        || (cells * profiles + totals + accounting * 2 + spatial.reductions.len())
            .saturating_add(document.outputs.len())
            > MAX_OUTPUTS
        || cells * fields + accounting * 2 + document.states.len() > MAX_STATES
    {
        return Err(at(
            "spatial",
            "spatial model exceeds the definition or output expansion budget",
        ));
    }
    let mut nodes = cells.saturating_mul(10 * fields);
    let mut charge = |expr: &Expr, copies: usize| {
        let mut size = 0;
        crate::compile::check_size(expr, 0, &mut size, 256).map_err(|mut error| {
            error.expression = Some("spatial".into());
            error
        })?;
        nodes = nodes.saturating_add(size.saturating_mul(copies));
        if nodes > 1_000_000 {
            return Err(at(
                "spatial",
                "spatial expressions exceed the expansion budget",
            ));
        }
        Ok(())
    };
    for definition in &spatial.local_definitions {
        charge(&definition.expression, cells)?;
    }
    for reduction in &spatial.reductions {
        if let Some(weight) = &reduction.weight {
            charge(weight, cells)?;
        }
    }
    for field in &spatial.fields {
        charge(&field.initial, cells)?;
        charge(&field.reaction, cells)?;
        let mut transport =
            |lower: &Boundary, upper: &Boundary, advection: Option<&Advection>, lines| {
                for boundary in [lower, upper] {
                    let expr = match boundary {
                        Boundary::FixedConcentration { concentration }
                        | Boundary::Robin { concentration, .. } => Some(concentration),
                        Boundary::InwardFlux { density } => Some(density),
                        _ => None,
                    };
                    if let Some(expr) = expr {
                        charge(expr, lines)?;
                    }
                }
                if let Some(advection) = advection {
                    charge(&advection.inlet_concentration, lines)?;
                    if let Some(inlet) = &advection.upper_inlet_concentration {
                        charge(inlet, lines)?;
                    }
                }
                Ok::<_, Error>(())
            };
        if mesh.tensor {
            for (name, operator) in &field.operators {
                if let AxisOperator::Continuous {
                    lower,
                    upper,
                    advection,
                    ..
                } = operator
                {
                    let axis = mesh
                        .axes
                        .iter()
                        .find(|axis| axis.name() == name)
                        .ok_or_else(|| at("spatial", format!("unknown transport axis {name}")))?;
                    transport(lower, upper, advection.as_ref(), cells / axis.len())?;
                }
            }
        } else {
            transport(&field.lower, &field.upper, field.advection.as_ref(), 1)?;
        }
    }
    let mut occupied: BTreeSet<_> = document
        .parameters
        .iter()
        .map(|p| p.name.as_str())
        .chain(document.covariates.iter().map(|p| p.name.as_str()))
        .chain(document.individual.iter().map(|p| p.name.as_str()))
        .chain(document.definitions.iter().map(|p| p.name.as_str()))
        .chain(document.states.iter().map(|p| p.name.as_str()))
        .chain(document.switches.iter().map(|p| p.name.as_str()))
        .chain(document.dose_history.iter().map(|p| p.name.as_str()))
        .chain(document.dose_switches.iter().map(|p| p.name.as_str()))
        .chain(["time"])
        .collect();
    for axis in &mesh.axes {
        if !occupied.insert(axis.name()) {
            return Err(at("spatial.axis", "axis shadows an existing model symbol"));
        }
    }
    let mut local = BTreeSet::new();
    for name in spatial
        .fields
        .iter()
        .map(|f| f.name.as_str())
        .chain(spatial.local_definitions.iter().map(|d| d.name.as_str()))
    {
        if !identifier(name) || name.starts_with("input_") || !occupied.insert(name) {
            return Err(at(
                "spatial",
                format!("invalid or conflicting local symbol {name}"),
            ));
        }
        local.insert(name);
    }
    Ok(local)
}

struct Face<'a> {
    area: f64,
    area_unit: &'a str,
    coordinate_unit: &'a str,
    half_spacing: f64,
}

fn negate(value: Expr) -> Expr {
    Expr::Unary {
        operator: qspquest_core::expression::Unary::Negative,
        arguments: Box::new([value]),
    }
}

fn define(
    document: &mut ModelDocument,
    name: String,
    expression: Expr,
    unit: Option<String>,
) -> Expr {
    let symbol = Expr::symbol(&name);
    document.definitions.push(Definition {
        name,
        expression,
        unit,
    });
    symbol
}

// Unit-checked definitions have a source node/depth limit. Group by the
// actual expression size so a weighted aggregate spends that limit on its
// weights as well as on the additions.
fn expression_shape(expr: &Expr) -> (usize, usize) {
    expr.children()
        .iter()
        .map(|child| expression_shape(child))
        .fold((1, 0), |(nodes, depth), (child_nodes, child_depth)| {
            (nodes + child_nodes, depth.max(child_depth + 1))
        })
}

fn compact_term(document: &mut ModelDocument, name: String, expression: Expr) -> Expr {
    let (nodes, depth) = expression_shape(&expression);
    if nodes > 192 || depth > 25 {
        define(document, name, expression, None)
    } else {
        expression
    }
}

fn grouped_sum(document: &mut ModelDocument, name: &str, terms: &[Expr], empty: Expr) -> Expr {
    if terms.is_empty() {
        return empty;
    }
    let mut grouped = std::borrow::Cow::Borrowed(terms);
    let mut group_number = 0;
    loop {
        let mut groups = Vec::new();
        let mut start = 0;
        let mut nodes = 0;
        for (index, term) in grouped.iter().enumerate() {
            let (size, _) = expression_shape(term);
            if index > start && (nodes + size + 1 > 256 || index - start == 24) {
                groups.push(define(
                    document,
                    format!("{name}_group_{group_number}"),
                    sum(&grouped[start..index]),
                    None,
                ));
                group_number += 1;
                start = index;
                nodes = 0;
            }
            nodes += size + usize::from(index > start);
        }
        if start == 0 {
            return sum(&grouped);
        }
        groups.push(define(
            document,
            format!("{name}_group_{group_number}"),
            sum(&grouped[start..]),
            None,
        ));
        group_number += 1;
        grouped = std::borrow::Cow::Owned(groups);
    }
}

fn output_sum(document: &mut ModelDocument, name: String, terms: &[Expr], unit: &str) {
    let result = grouped_sum(document, &name, terms, quantity(0.0, unit));
    let expression = define(document, name.clone(), result, Some(unit.into()));
    document.outputs.push(Output {
        name,
        unit: unit.into(),
        expression,
    });
}

fn diffusivities(
    diffusivity: Option<&Diffusivity>,
    grid: &Grid,
    source: &ModelDocument,
    path: &str,
) -> Result<(Vec<Expr>, bool), Error> {
    let unit = format!("({})2/s", grid.coordinate_unit);
    let count = grid.centers.len();
    match diffusivity {
        Some(Diffusivity::Uniform(input)) => Ok((
            vec![coefficient(input, &unit, source, path, true)?; count],
            true,
        )),
        Some(Diffusivity::Cells(CellDiffusivity::PerCell { values })) => {
            if values.len() != count {
                return Err(at(
                    path,
                    "per-cell diffusivity needs one value per cell along this axis",
                ));
            }
            Ok((
                values
                    .iter()
                    .map(|value| coefficient(value, &unit, source, path, true))
                    .collect::<Result<Vec<_>, _>>()?,
                false,
            ))
        }
        None => Ok((vec![quantity(0.0, &unit); count], true)),
    }
}

struct ContinuousOperator<'a> {
    diffusivity: Option<&'a Diffusivity>,
    advection: Option<&'a Advection>,
    lower: &'a Boundary,
    upper: &'a Boundary,
}

struct FieldLowering<'a> {
    source: &'a ModelDocument,
    document: &'a mut ModelDocument,
    mesh: &'a Topology,
    local: &'a BTreeSet<&'a str>,
    field: &'a Field,
    path: String,
    net: Vec<Vec<Expr>>,
    boundaries: Vec<Expr>,
    scalar_exchange: BTreeMap<&'a str, Vec<Expr>>,
}

impl<'a> FieldLowering<'a> {
    fn continuous(
        &mut self,
        dimension: usize,
        grid: &Grid,
        op: ContinuousOperator<'a>,
    ) -> Result<(), Error> {
        let count = grid.centers.len();
        let stride = self.mesh.strides[dimension];
        let (diffusivities, uniform) =
            diffusivities(op.diffusivity, grid, self.source, &self.path)?;
        let immobile = uniform
            && matches!(&diffusivities[0], Expr::Quantity { quantity } if quantity.value == 0.0);
        let velocity = op
            .advection
            .map(|flow| {
                coefficient(
                    &flow.velocity,
                    &format!("({})/s", grid.coordinate_unit),
                    self.source,
                    &self.path,
                    flow.upper_inlet_concentration.is_none(),
                )
            })
            .transpose()?;
        if grid.face_measures[0] == 0.0 && !matches!(op.lower, Boundary::NoFlux) {
            return Err(at(
                &self.path,
                "a radial axis starting at zero radius requires a no_flux lower boundary",
            ));
        }
        if velocity.is_some()
            && [op.lower, op.upper]
                .iter()
                .any(|end| matches!(end, Boundary::Exchange { .. }))
        {
            return Err(at(
                &self.path,
                "advection and compartment exchange cannot share a boundary",
            ));
        }
        for boundary in [op.lower, op.upper] {
            if let Boundary::Exchange { compartment, .. } = boundary {
                if !self
                    .source
                    .states
                    .iter()
                    .any(|state| &state.name == compartment)
                {
                    return Err(at(
                        &self.path,
                        format!("unknown scalar exchange compartment {compartment}"),
                    ));
                }
            }
        }
        let area_unit = self.mesh.face_unit(dimension, grid);
        let mesh = self.mesh;
        let local_names = self.local;
        let starts = (0..mesh.count).filter(|&cell| mesh.index(cell, dimension) == 0);
        for (line, start) in starts.enumerate() {
            let transverse = mesh.measure(start, Some(dimension)) * self.field.transport_fraction;
            let cell = |i| Expr::symbol(cell_name(&self.field.name, start + i * stride));
            for face in 0..=count {
                let lower = face == 0;
                let boundary = if lower {
                    Some(op.lower)
                } else if face == count {
                    Some(op.upper)
                } else {
                    None
                };
                let area = grid.face_measures[face] * transverse;
                let edge_cell = if lower { 0 } else { face - 1 };
                let resolve = |value: &Expr| {
                    if !mesh.tensor {
                        return value.clone();
                    }
                    let cell = start + edge_cell * stride;
                    let mut points = mesh.coordinates(cell);
                    points[dimension].position = grid.layout.faces[face];
                    local_expr(value, local_names, &points, cell)
                };
                let diffusion = if let Some(condition) = boundary {
                    boundary_flux(
                        condition,
                        Face {
                            area,
                            area_unit: &area_unit,
                            coordinate_unit: &grid.coordinate_unit,
                            half_spacing: grid.widths[edge_cell] / 2.0,
                        },
                        &diffusivities[edge_cell],
                        |external| {
                            let inside = cell(edge_cell);
                            if lower {
                                Expr::binary(Binary::Subtract, external.clone(), inside)
                            } else {
                                Expr::binary(Binary::Subtract, inside, external.clone())
                            }
                        },
                        resolve,
                        lower,
                        self.source,
                        &self.path,
                    )?
                } else if !immobile {
                    let widths = (&grid.widths[face - 1], &grid.widths[face]);
                    let area_times_conductance = if uniform {
                        let length = (widths.0 + widths.1) / 2.0;
                        let geometry_unit = format!("({area_unit})/({})", grid.coordinate_unit);
                        Expr::binary(
                            Binary::Multiply,
                            quantity(area / length, &geometry_unit),
                            diffusivities[face].clone(),
                        )
                    } else {
                        Expr::binary(
                            Binary::Multiply,
                            quantity(area, &area_unit),
                            diffusive_conductance(
                                &diffusivities[face - 1],
                                &diffusivities[face],
                                *widths.0,
                                *widths.1,
                                &grid.coordinate_unit,
                                self.source,
                            ),
                        )
                    };
                    Some(Expr::binary(
                        Binary::Multiply,
                        area_times_conductance,
                        Expr::binary(Binary::Subtract, cell(face - 1), cell(face)),
                    ))
                } else {
                    None
                };
                let advection = op.advection.zip(velocity.as_ref()).map(|(flow, velocity)| {
                    advective_flux(
                        flow,
                        velocity,
                        (area, &area_unit),
                        face,
                        &cell,
                        grid,
                        resolve,
                    )
                });
                let expression = match (diffusion, advection) {
                    (Some(a), Some(b)) => Some(Expr::binary(Binary::Add, a, b)),
                    (a, b) => a.or(b),
                };
                let Some(expression) = expression else {
                    continue;
                };
                let name = if mesh.tensor {
                    format!(
                        "{}_{}_line_{line}_face_{face}",
                        self.field.name, grid.layout.axis
                    )
                } else {
                    format!("{}_face_{face}", self.field.name)
                };
                let flux = define(self.document, name, expression, None);
                if face > 0 {
                    self.net[start + (face - 1) * stride].push(negate(flux.clone()));
                }
                if face < count {
                    self.net[start + face * stride].push(flux.clone());
                }
                if let Some(boundary) = boundary {
                    if let Boundary::Exchange { compartment, .. } = boundary {
                        let outward = if lower {
                            negate(flux.clone())
                        } else {
                            flux.clone()
                        };
                        self.scalar_exchange
                            .entry(compartment)
                            .or_default()
                            .push(outward);
                    }
                    if self.field.account {
                        self.boundaries
                            .push(if lower { flux } else { negate(flux) });
                    }
                }
            }
        }
        Ok(())
    }

    fn categorical(
        &mut self,
        dimension: usize,
        labels: &[String],
        edges: &[qspquest_core::spatial::Transfer],
    ) -> Result<(), Error> {
        let mut pairs = BTreeSet::new();
        let stride = self.mesh.strides[dimension];
        for edge in edges {
            let label = |name: &str| {
                labels
                    .iter()
                    .position(|label| label == name)
                    .ok_or_else(|| at(&self.path, format!("unknown transfer category {name}")))
            };
            let from = label(&edge.from)?;
            let to = label(&edge.to)?;
            if from == to || !pairs.insert((from, to)) {
                return Err(at(
                    &self.path,
                    "categorical transitions require distinct endpoints and unique directed edges",
                ));
            }
            let rate = coefficient(&edge.rate, "1/s", self.source, &self.path, true)?;
            for (line, start) in (0..self.mesh.count)
                .filter(|&cell| self.mesh.index(cell, dimension) == 0)
                .enumerate()
            {
                let donor = start + from * stride;
                let receiver = start + to * stride;
                let amount = Expr::binary(
                    Binary::Multiply,
                    Expr::symbol(cell_name(&self.field.name, donor)),
                    self.volume(donor)?,
                );
                let expression = Expr::binary(Binary::Multiply, rate.clone(), amount);
                let name = format!(
                    "{}_{}_line_{line}_transfer_{from}_{to}",
                    self.field.name,
                    self.mesh.axes[dimension].name()
                );
                let flux = define(self.document, name, expression, None);
                self.net[donor].push(negate(flux.clone()));
                self.net[receiver].push(flux);
            }
        }
        Ok(())
    }

    fn volume(&self, cell: usize) -> Result<Expr, Error> {
        let value = self.mesh.measure(cell, None) * self.field.storage_fraction;
        if !value.is_finite() || value <= 0.0 {
            return Err(at(
                &self.path,
                "effective storage measure is outside the representable range",
            ));
        }
        Ok(quantity(value, &self.mesh.measure_unit))
    }

    fn finish(self, spatial: &Spatial, layout: &mut SpatialLayout) -> Result<(), Error> {
        let field = self.field;
        for (name, amounts) in &self.scalar_exchange {
            let extra = grouped_sum(
                self.document,
                &format!("{name}_{}_exchange", field.name),
                amounts,
                quantity(0.0, "1"),
            );
            let state = self
                .document
                .states
                .iter_mut()
                .find(|state| state.name == *name)
                .expect("scalar exchange target validated");
            state.rhs = Expr::binary(
                Binary::Add,
                std::mem::replace(&mut state.rhs, Expr::number(0.0)),
                extra,
            );
        }

        let capacity = self.mesh.count;
        let mut names = Vec::with_capacity(capacity);
        let mut amounts = Vec::with_capacity(capacity);
        let mut reaction_amounts = Vec::new();
        for (index, net) in self.net.iter().enumerate() {
            let coordinates = self.mesh.coordinates(index);
            let volume = self.volume(index)?;
            let reaction = compact_term(
                self.document,
                format!("{}_cell_{index}_reaction", field.name),
                local_expr(&field.reaction, self.local, &coordinates, index),
            );
            let mut rhs = if net.is_empty() {
                reaction.clone()
            } else {
                let rate = grouped_sum(
                    self.document,
                    &format!("{}_cell_{index}_net", field.name),
                    net,
                    quantity(0.0, "1"),
                );
                Expr::binary(
                    Binary::Add,
                    reaction.clone(),
                    Expr::binary(Binary::Divide, rate, volume.clone()),
                )
            };
            let name = cell_name(&field.name, index);
            let cell = Expr::symbol(&name);
            let dosing = if let Some(amount_unit) = &field.dose_unit {
                rhs = Expr::binary(Binary::Add, rhs, Expr::symbol(format!("input_{name}")));
                Some(Dosing {
                    modes: vec![
                        qspquest_core::model::DeliveryMode::Bolus,
                        qspquest_core::model::DeliveryMode::Infusion,
                    ],
                    amount_unit: amount_unit.clone(),
                    scale: Expr::binary(Binary::Divide, Expr::number(1.0), volume.clone()),
                    lag: None,
                })
            } else {
                None
            };
            self.document.states.push(State {
                name: name.clone(),
                unit: field.unit.clone(),
                initial: Initial::Expression {
                    expression: local_expr(&field.initial, self.local, &coordinates, index),
                },
                rhs,
                dosing,
            });
            if field.sample {
                self.document.outputs.push(Output {
                    name: name.clone(),
                    unit: field.unit.clone(),
                    expression: cell.clone(),
                });
                names.push(name);
            }
            amounts.push(Expr::binary(Binary::Multiply, cell, volume.clone()));
            if field.account {
                reaction_amounts.push(Expr::binary(Binary::Multiply, reaction, volume));
            }
        }
        if let Some(unit) = &field.total_unit {
            output_sum(
                self.document,
                format!("{}_total", field.name),
                &amounts,
                unit,
            );
        }
        for reduction in spatial
            .reductions
            .iter()
            .filter(|item| item.field == field.name)
        {
            let mut selection = Vec::new();
            for (name, label) in &reduction.select {
                let Some((axis, MeshAxis::Categorical { labels, .. })) = self
                    .mesh
                    .axes
                    .iter()
                    .enumerate()
                    .find(|(_, axis)| axis.name() == name)
                else {
                    return Err(at(
                        &self.path,
                        format!("reduction selects unknown categorical axis {name}"),
                    ));
                };
                let Some(index) = labels.iter().position(|item| item == label) else {
                    return Err(at(
                        &self.path,
                        format!("reduction selects unknown category {label}"),
                    ));
                };
                selection.push((axis, index));
            }
            let selected: Vec<_> = amounts
                .iter()
                .enumerate()
                .filter(|(cell, _)| {
                    selection
                        .iter()
                        .all(|&(axis, index)| self.mesh.index(*cell, axis) == index)
                })
                .map(|(cell, amount)| {
                    if let Some(weight) = &reduction.weight {
                        let weight = compact_term(
                            self.document,
                            format!("{}_cell_{cell}_weight", reduction.name),
                            local_expr(weight, self.local, &self.mesh.coordinates(cell), cell),
                        );
                        Expr::binary(Binary::Multiply, amount.clone(), weight)
                    } else {
                        amount.clone()
                    }
                })
                .collect();
            output_sum(
                self.document,
                reduction.name.clone(),
                &selected,
                &reduction.unit,
            );
        }
        if field.account {
            let unit = field
                .total_unit
                .as_ref()
                .expect("accounting requires total_unit");
            let rate_unit = format!("({unit})/({})", self.document.time_unit);
            for (channel, terms) in [
                ("reaction", reaction_amounts.as_slice()),
                ("boundary", self.boundaries.as_slice()),
            ] {
                let name = format!("{}_{}_amount", field.name, channel);
                let rhs = grouped_sum(self.document, &name, terms, quantity(0.0, &rate_unit));
                self.document.states.push(State {
                    name: name.clone(),
                    unit: unit.clone(),
                    initial: Initial::Expression {
                        expression: quantity(0.0, unit),
                    },
                    rhs,
                    dosing: None,
                });
                self.document.outputs.push(Output {
                    expression: Expr::symbol(&name),
                    name,
                    unit: unit.clone(),
                });
            }
        }
        layout.fields.push(FieldLayout {
            field: field.name.clone(),
            unit: field.unit.clone(),
            columns: names,
        });
        Ok(())
    }
}

pub(super) fn lower(
    source: &ModelDocument,
    spatial: &Spatial,
) -> Result<(ModelDocument, SpatialLayout), Error> {
    let mesh = Topology::new(spatial)?;
    let local = validate_source(source, spatial, &mesh)?;
    let mut layout = mesh.layout();
    let mut document = source.clone();
    document.spatial = None;
    for reduction in &spatial.reductions {
        if !identifier(&reduction.name)
            || !spatial
                .fields
                .iter()
                .any(|field| field.name == reduction.field)
        {
            return Err(at(
                "spatial.reductions",
                "reduction requires a valid name and field",
            ));
        }
    }
    for index in 0..mesh.count {
        let coordinates = mesh.coordinates(index);
        for definition in &spatial.local_definitions {
            define(
                &mut document,
                cell_name(&definition.name, index),
                local_expr(&definition.expression, &local, &coordinates, index),
                definition.unit.clone(),
            );
        }
    }
    for field in &spatial.fields {
        let path = format!("spatial.fields.{}", field.name);
        if [field.storage_fraction, field.transport_fraction]
            .into_iter()
            .any(|fraction| !fraction.is_finite() || fraction <= 0.0 || fraction > 1.0)
        {
            return Err(at(
                &path,
                "storage and transport fractions must be in (0, 1]",
            ));
        }
        if field.account && field.total_unit.is_none() {
            return Err(at(&path, "amount accounting requires total_unit"));
        }
        let mut lower = FieldLowering {
            source,
            document: &mut document,
            mesh: &mesh,
            local: &local,
            field,
            path,
            net: vec![Vec::new(); mesh.count],
            boundaries: Vec::new(),
            scalar_exchange: BTreeMap::new(),
        };
        if mesh.tensor {
            if field.diffusivity.is_some()
                || field.advection.is_some()
                || !matches!(field.lower, Boundary::NoFlux)
                || !matches!(field.upper, Boundary::NoFlux)
            {
                return Err(at(
                    &lower.path,
                    "tensor fields declare transport under operators",
                ));
            }
            for (name, op) in &field.operators {
                let Some((dimension, axis)) = mesh
                    .axes
                    .iter()
                    .enumerate()
                    .find(|(_, axis)| axis.name() == name)
                else {
                    return Err(at(&lower.path, format!("unknown transport axis {name}")));
                };
                match (axis, op) {
                    (
                        MeshAxis::Continuous(grid),
                        AxisOperator::Continuous {
                            diffusivity,
                            advection,
                            lower: left,
                            upper,
                        },
                    ) => {
                        lower.continuous(
                            dimension,
                            grid,
                            ContinuousOperator {
                                diffusivity: diffusivity.as_ref(),
                                advection: advection.as_ref(),
                                lower: left,
                                upper,
                            },
                        )?;
                    }
                    (
                        MeshAxis::Categorical { labels, .. },
                        AxisOperator::Categorical { transfers },
                    ) => {
                        lower.categorical(dimension, labels, transfers)?;
                    }
                    _ => {
                        return Err(at(
                            &lower.path,
                            format!("operator does not match axis kind for {name}"),
                        ))
                    }
                }
            }
        } else if let MeshAxis::Continuous(grid) = &mesh.axes[0] {
            if !field.operators.is_empty() {
                return Err(at(
                    &lower.path,
                    "the legacy axis declares transport directly on the field",
                ));
            }
            lower.continuous(
                0,
                grid,
                ContinuousOperator {
                    diffusivity: field.diffusivity.as_ref(),
                    advection: field.advection.as_ref(),
                    lower: &field.lower,
                    upper: &field.upper,
                },
            )?;
        }
        lower.finish(spatial, &mut layout)?;
    }
    Ok((document, layout))
}

impl CompiledDocument {
    pub(super) fn compile_spatial(
        source: &ModelDocument,
        spatial: &Spatial,
    ) -> Result<Arc<Self>, Error> {
        if source.linear_pk.is_some() {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "spatial models require explicit scalar states for compartment coupling",
            ));
        }
        let (document, layout) = lower(source, spatial)?;
        let mut compiled = Self::compile(&document)?;
        let inner =
            Arc::get_mut(&mut compiled).expect("new compiled spatial model is uniquely owned");
        inner.model_content_hash = canonical_hash(
            &serde_json::to_value(source).map_err(|error| invalid(error.to_string()))?,
        )?;
        inner.spatial_layout = Some(layout);
        Ok(compiled)
    }
}
