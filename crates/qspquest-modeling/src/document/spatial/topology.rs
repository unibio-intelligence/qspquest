use super::{at, identifier, value_in, Grid, MAX_STATES};
use qspquest_core::{
    spatial::{AxisLayout, Geometry, Spatial, SpatialLayout, TensorAxis},
    Error,
};
use std::collections::BTreeSet;

pub(super) enum MeshAxis {
    Continuous(Grid),
    Categorical {
        name: String,
        labels: Vec<String>,
        weights: Vec<f64>,
        unit: String,
    },
}

impl MeshAxis {
    pub(super) fn name(&self) -> &str {
        match self {
            Self::Continuous(grid) => &grid.layout.axis,
            Self::Categorical { name, .. } => name,
        }
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Continuous(grid) => grid.centers.len(),
            Self::Categorical { labels, .. } => labels.len(),
        }
    }

    fn weight(&self, index: usize) -> f64 {
        match self {
            Self::Continuous(grid) => grid.cell_measures[index],
            Self::Categorical { weights, .. } => weights[index],
        }
    }

    fn measure_unit(&self) -> &str {
        match self {
            Self::Continuous(grid) => &grid.cell_unit,
            Self::Categorical { unit, .. } => unit,
        }
    }

    fn coordinate(&self, index: usize) -> Coordinate<'_> {
        let (position, unit) = match self {
            Self::Continuous(grid) => {
                (grid.layout.centers[index], grid.layout.length_unit.as_str())
            }
            Self::Categorical { .. } => (index as f64, "1"),
        };
        Coordinate {
            name: self.name(),
            position,
            unit,
        }
    }

    fn layout(&self) -> AxisLayout {
        match self {
            Self::Continuous(grid) => AxisLayout::Continuous {
                name: grid.layout.axis.clone(),
                unit: grid.layout.length_unit.clone(),
                faces: grid.layout.faces.clone(),
                centers: grid.layout.centers.clone(),
            },
            Self::Categorical { name, labels, .. } => AxisLayout::Categorical {
                name: name.clone(),
                categories: labels.clone(),
            },
        }
    }
}

pub(super) struct Coordinate<'a> {
    pub name: &'a str,
    pub position: f64,
    pub unit: &'a str,
}

pub(super) struct Topology {
    pub axes: Vec<MeshAxis>,
    pub count: usize,
    pub strides: Vec<usize>,
    pub tensor: bool,
    pub measure_unit: String,
}

impl Topology {
    pub(super) fn new(spatial: &Spatial) -> Result<Self, Error> {
        let path = "spatial.axes";
        let (axes, tensor) = match (&spatial.axis, spatial.axes.as_slice()) {
            (Some(axis), []) => (vec![MeshAxis::Continuous(Grid::new(axis)?)], false),
            (None, axes) if (1..=4).contains(&axes.len()) => {
                let axes = axes.iter().map(|axis| match axis {
                    TensorAxis::Continuous { axis } => Ok(MeshAxis::Continuous(Grid::new(axis)?)),
                    TensorAxis::Categorical { name, categories } => {
                        if !identifier(name) || name.starts_with("input_") || categories.is_empty()
                            || categories.len() > MAX_STATES
                        {
                            return Err(at(path, "categorical axes need an identifier and categories within the cell budget"));
                        }
                        let mut labels = BTreeSet::new();
                        let unit = categories.iter().find_map(|item| item.measure.as_ref())
                            .map_or("1", |amount| amount.unit.as_str());
                        let weights = categories.iter().map(|item| {
                            if !identifier(&item.name) || !labels.insert(item.name.as_str()) {
                                return Err(at(path, "category labels must be unique identifiers"));
                            }
                            let weight = item.measure.as_ref().map_or_else(
                                || if unit == "1" { Ok(1.0) } else { Err(at(path, "all categories on this axis require a measure")) },
                                |amount| value_in(amount, unit, path),
                            )?;
                            if !weight.is_finite() || weight <= 0.0 {
                                return Err(at(path, "category measures must be finite and positive"));
                            }
                            Ok(weight)
                        }).collect::<Result<Vec<_>, _>>()?;
                        Ok(MeshAxis::Categorical {
                            name: name.clone(),
                            labels: categories.iter().map(|item| item.name.clone()).collect(),
                            weights,
                            unit: unit.into(),
                        })
                    }
                }).collect::<Result<Vec<_>, _>>()?;
                // Planar, cylindrical and spherical measures already span a volume, so
                // a product with another continuous axis would count a dimension twice.
                let continuous: Vec<_> = spatial
                    .axes
                    .iter()
                    .filter_map(|axis| match axis {
                        TensorAxis::Continuous { axis } => Some(&axis.geometry),
                        TensorAxis::Categorical { .. } => None,
                    })
                    .collect();
                if continuous.len() > 1
                    && continuous
                        .iter()
                        .any(|geometry| **geometry != Geometry::Cartesian)
                {
                    return Err(at(
                        path,
                        "use cartesian geometry on every continuous axis of a mesh with \
                         several continuous axes; planar, cylindrical and spherical axes \
                         combine only with categorical axes",
                    ));
                }
                (axes, true)
            }
            _ => {
                return Err(at(
                    path,
                    "supply one legacy axis or one to four tensor axes",
                ))
            }
        };
        let mut strides = vec![1; axes.len()];
        let mut count = 1usize;
        for (axis, stride) in axes.iter().zip(&mut strides).rev() {
            *stride = count;
            count = count.saturating_mul(axis.len());
        }
        if count > MAX_STATES {
            return Err(at(path, "tensor cell count exceeds the expansion budget"));
        }
        let measure_unit = product_unit(axes.iter().map(MeshAxis::measure_unit));
        Ok(Self {
            axes,
            count,
            strides,
            tensor,
            measure_unit,
        })
    }

    pub(super) fn layout(&self) -> SpatialLayout {
        if !self.tensor {
            if let MeshAxis::Continuous(grid) = &self.axes[0] {
                return grid.layout.clone();
            }
        }
        SpatialLayout {
            axis: String::new(),
            length_unit: String::new(),
            faces: Vec::new(),
            centers: Vec::new(),
            fields: Vec::new(),
            axes: self.axes.iter().map(MeshAxis::layout).collect(),
            shape: self.axes.iter().map(MeshAxis::len).collect(),
        }
    }

    pub(super) fn index(&self, cell: usize, dimension: usize) -> usize {
        cell / self.strides[dimension] % self.axes[dimension].len()
    }

    pub(super) fn coordinates(&self, cell: usize) -> Vec<Coordinate<'_>> {
        self.axes
            .iter()
            .enumerate()
            .map(|(dimension, axis)| axis.coordinate(self.index(cell, dimension)))
            .collect()
    }

    pub(super) fn measure(&self, cell: usize, skip: Option<usize>) -> f64 {
        self.axes
            .iter()
            .enumerate()
            .filter(|(dimension, _)| Some(*dimension) != skip)
            .map(|(dimension, axis)| axis.weight(self.index(cell, dimension)))
            .product()
    }

    pub(super) fn face_unit(&self, dimension: usize, grid: &Grid) -> String {
        product_unit(self.axes.iter().enumerate().map(|(other, axis)| {
            if dimension == other {
                &grid.face_unit
            } else {
                axis.measure_unit()
            }
        }))
    }
}

pub(super) fn product_unit<'a>(units: impl Iterator<Item = &'a str>) -> String {
    let units: Vec<_> = units.filter(|unit| *unit != "1").collect();
    match units.as_slice() {
        [] => "1".into(),
        [unit] => (*unit).into(),
        _ => units
            .iter()
            .map(|unit| format!("({unit})"))
            .collect::<Vec<_>>()
            .join("."),
    }
}
