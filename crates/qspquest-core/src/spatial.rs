//! Cell-centered finite-volume spatial declarations.
use crate::{
    expression::Expr,
    model::{Definition, Quantity},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spatial {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<Axis>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<TensorAxis>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reductions: Vec<Reduction>,
    pub fields: Vec<Field>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_definitions: Vec<Definition>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TensorAxis {
    Continuous {
        axis: Axis,
    },
    Categorical {
        name: String,
        categories: Vec<Category>,
    },
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<Quantity>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AxisOperator {
    Continuous {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diffusivity: Option<Diffusivity>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        advection: Option<Advection>,
        #[serde(default)]
        lower: Boundary,
        #[serde(default)]
        upper: Boundary,
    },
    Categorical {
        transfers: Vec<Transfer>,
    },
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub from: String,
    pub to: String,
    /// First-order transfer rate acting on the donor amount.
    pub rate: Coefficient,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reduction {
    pub name: String,
    pub field: String,
    pub unit: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub select: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<Expr>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Axis {
    pub name: String,
    pub lower: Quantity,
    pub upper: Quantity,
    pub cells: usize,
    /// All face positions, including both bounds. Omit for a uniform grid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faces: Vec<Quantity>,
    pub geometry: Geometry,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Geometry {
    /// The axis contributes its coordinate interval to the product measure.
    Cartesian,
    Planar {
        cross_section: Quantity,
    },
    Cylindrical {
        axial_length: Quantity,
    },
    Spherical,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Coefficient {
    Quantity { quantity: Quantity },
    Parameter { name: String },
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Diffusivity {
    Uniform(Coefficient),
    Cells(CellDiffusivity),
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CellDiffusivity {
    PerCell { values: Vec<Coefficient> },
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdvectionScheme {
    #[default]
    Upwind,
    Muscl,
}

impl AdvectionScheme {
    fn is_upwind(&self) -> bool {
        *self == Self::Upwind
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Boundary {
    #[default]
    NoFlux,
    /// Imposed inward flux per face measure, including renewal from a reduction.
    InwardFlux {
        density: Expr,
    },
    FixedConcentration {
        concentration: Expr,
    },
    Robin {
        concentration: Expr,
        permeability: Coefficient,
    },
    /// Robin exchange with a scalar amount state at a fixed volume.
    Exchange {
        compartment: String,
        volume: Quantity,
        permeability: Coefficient,
    },
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Advection {
    /// Positive velocity points toward increasing coordinates.
    pub velocity: Coefficient,
    pub inlet_concentration: Expr,
    /// Supply an inlet at the upper face to allow negative velocities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_inlet_concentration: Option<Expr>,
    #[serde(default, skip_serializing_if = "AdvectionScheme::is_upwind")]
    pub scheme: AdvectionScheme,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn one() -> f64 {
    1.0
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub unit: String,
    /// Cell-average initial expression. Use the axis name for the cell center.
    pub initial: Expr,
    /// Local concentration rate. Field and local definition names refer to this cell.
    pub reaction: Expr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diffusivity: Option<Diffusivity>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub operators: BTreeMap<String, AxisOperator>,
    /// Emit integrated local reaction and boundary amounts.
    #[serde(default, skip_serializing_if = "is_false")]
    pub account: bool,
    /// Enable administrations to individual field cells in this amount unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dose_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advection: Option<Advection>,
    #[serde(default = "one")]
    pub storage_fraction: f64,
    #[serde(default = "one")]
    pub transport_fraction: f64,
    #[serde(default)]
    pub lower: Boundary,
    #[serde(default)]
    pub upper: Boundary,
    /// Include a concentration column for each cell.
    #[serde(default)]
    pub sample: bool,
    /// Optionally report the volume-weighted total in this amount unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_unit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpatialLayout {
    pub axis: String,
    pub length_unit: String,
    pub faces: Vec<f64>,
    pub centers: Vec<f64>,
    pub fields: Vec<FieldLayout>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<AxisLayout>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shape: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AxisLayout {
    Continuous {
        name: String,
        unit: String,
        faces: Vec<f64>,
        centers: Vec<f64>,
    },
    Categorical {
        name: String,
        categories: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FieldLayout {
    pub field: String,
    pub unit: String,
    /// Columns in increasing cell order. Empty when the field is not sampled.
    pub columns: Vec<String>,
}
