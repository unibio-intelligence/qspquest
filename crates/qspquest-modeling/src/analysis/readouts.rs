//! Named scalar readouts of one solved trajectory.
//!
//! A readout is an output value at one result row, or a sampled exposure
//! metric of one output over the whole result grid (see
//! [`super::exposure::exposure_summary`]). Readouts are admitted against the
//! prepared run before any sampling, so a wrong row or output is reported once
//! instead of rejecting every sample.
use super::common::*;
use super::exposure::exposure_summary;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Value,
    Auc,
    Cmax,
    Cmin,
    Tmax,
    Endpoint,
    TimeAboveThreshold,
}

impl Metric {
    fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "value" => Self::Value,
            "auc" => Self::Auc,
            "cmax" => Self::Cmax,
            "cmin" => Self::Cmin,
            "tmax" => Self::Tmax,
            "endpoint" => Self::Endpoint,
            "time_above_threshold" => Self::TimeAboveThreshold,
            _ => return fail(
                "readout metric must be value, auc, cmax, cmin, tmax, endpoint or time_above_threshold",
            ),
        })
    }
    fn name(&self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Auc => "auc",
            Self::Cmax => "cmax",
            Self::Cmin => "cmin",
            Self::Tmax => "tmax",
            Self::Endpoint => "endpoint",
            Self::TimeAboveThreshold => "time_above_threshold",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Readout {
    pub name: String,
    pub output: String,
    pub metric: Metric,
    pub row: Option<usize>,
    pub threshold: Option<f64>,
    /// Unit of the readout, known after [`admit`].
    pub unit: String,
    /// Planned time and side of `row`, known after [`admit`].
    pub coordinate: Option<(f64, String)>,
}

impl Readout {
    pub fn describe(&self) -> Value {
        json!({
            "name": self.name,
            "output": self.output,
            "metric": self.metric.name(),
            "row": self.row,
            "threshold": self.threshold,
            "unit": self.unit,
        })
    }
}

pub const MAX_READOUTS: usize = 50;

/// Parse `[{output, metric?, row?, threshold?, name?}]`. `metric` defaults to
/// `value`, which needs `row`; `time_above_threshold` needs `threshold`.
pub fn parse(value: &Value) -> Result<Vec<Readout>> {
    let Some(items) = value.as_array() else {
        return fail(format!(
            "readouts must be an array of 1..{MAX_READOUTS} readout records"
        ));
    };
    if !(1..=MAX_READOUTS).contains(&items.len()) {
        return fail(format!(
            "readouts must be an array of 1..{MAX_READOUTS} readout records"
        ));
    }
    let mut readouts: Vec<Readout> = Vec::new();
    for item in items {
        let Some(object) = item.as_object() else {
            return fail("each readout must be an object with an output");
        };
        if let Some(key) = object
            .keys()
            .find(|k| !["name", "output", "metric", "row", "threshold"].contains(&k.as_str()))
        {
            return fail(format!("unknown readout field {key}"));
        }
        let output = match object.get("output").and_then(Value::as_str) {
            Some(o) if !o.is_empty() => o.to_string(),
            _ => return fail("each readout must name an output"),
        };
        let metric = match object.get("metric").filter(|v| !v.is_null()) {
            None => Metric::Value,
            Some(Value::String(name)) => Metric::parse(name)?,
            Some(_) => return fail("readout metric must be a string"),
        };
        let row = match object.get("row").filter(|v| !v.is_null()) {
            None if metric == Metric::Value => {
                return fail(format!("readout of {output} with metric value needs a row"))
            }
            None => None,
            Some(_) if metric != Metric::Value => {
                return fail("row applies only to readouts with metric value")
            }
            Some(v) => Some(integer(Some(v), "readout.row", 0, u32::MAX as u64)? as usize),
        };
        let threshold = match object.get("threshold").filter(|v| !v.is_null()) {
            None if metric == Metric::TimeAboveThreshold => {
                return fail("time_above_threshold readouts need a threshold")
            }
            None => None,
            Some(_) if metric != Metric::TimeAboveThreshold => {
                return fail("threshold applies only to time_above_threshold readouts")
            }
            v => Some(finite(v, "readout.threshold")?),
        };
        let name = match object.get("name").filter(|v| !v.is_null()) {
            None => match row {
                Some(r) => format!("{output}[{r}]"),
                None => format!("{output}.{}", metric.name()),
            },
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(_) => return fail("readout name must be a nonempty string"),
        };
        if readouts.iter().any(|r| r.name == name) {
            return fail(format!(
                "duplicate readout name {name}; give each readout a distinct name"
            ));
        }
        readouts.push(Readout {
            name,
            output,
            metric,
            row,
            threshold,
            unit: String::new(),
            coordinate: None,
        });
    }
    Ok(readouts)
}

/// Check outputs and rows against a prepared run summary from
/// [`super::planning`] and its planned `(time, side)` rows, and record each
/// readout's unit and planned row coordinate.
pub fn admit(readouts: &mut [Readout], prepared: &Value, grid: &[(f64, String)]) -> Result<()> {
    let rows = prepared["result_rows"].as_u64().unwrap_or(0) as usize;
    let time_unit = prepared["time_unit"].as_str().unwrap_or("").to_string();
    for readout in readouts.iter_mut() {
        let unit = prepared["outputs"]
            .as_array()
            .and_then(|outputs| {
                outputs
                    .iter()
                    .find(|o| o["name"] == json!(readout.output))
                    .and_then(|o| o["unit"].as_str())
            })
            .ok_or_else(|| {
                AnalysisError::new(
                    "invalid_input",
                    format!("unknown readout output {}", readout.output),
                )
            })?;
        if let Some(row) = readout.row {
            if row >= rows {
                return fail(format!(
                    "readout {} row {row} is outside the run's {rows} result rows",
                    readout.name
                ));
            }
            readout.coordinate = grid.get(row).cloned();
        } else if let Some(reason) = prepared["exposure_grid_error"].as_str() {
            // exposure_summary integrates over the result rows; a grid it
            // refuses would fail every simulation.
            return fail(format!(
                "readout {} cannot integrate the run's result rows: {reason}",
                readout.name
            ));
        }
        readout.unit = match readout.metric {
            Metric::Value | Metric::Cmax | Metric::Cmin | Metric::Endpoint => unit.to_string(),
            Metric::Auc => format!("{unit} * {time_unit}"),
            Metric::Tmax | Metric::TimeAboveThreshold => time_unit.clone(),
        };
    }
    Ok(())
}

/// Evaluate every readout of one solved run. A nonfinite readout is a
/// `domain` failure of that run.
pub fn evaluate(readouts: &[Readout], result: &RunOutput) -> Result<Vec<f64>> {
    let mut values = Vec::with_capacity(readouts.len());
    for readout in readouts {
        let value = match readout.metric {
            Metric::Value => {
                let Some((column, _)) = result.column(&readout.output) else {
                    return fail(format!("unknown readout output {}", readout.output));
                };
                let row = readout.row.expect("value readouts have a row");
                // A root event can insert or reorder rows, so check the row
                // still holds the planned time and side before reading it.
                if let Some((time, side)) = &readout.coordinate {
                    let found = result.times.get(row).zip(result.sides.get(row));
                    if found != Some((time, side)) {
                        let now =
                            found.map_or("no row".to_string(), |(t, s)| format!("time {t} ({s})"));
                        return fail_code(
                            format!(
                                "readout {}: a sampled parameter moves result row {row} from time {time} ({side}) to {now}; use exposure metrics or fixed sample times away from events",
                                readout.name
                            ),
                            "unsupported",
                        );
                    }
                }
                *column.get(row).ok_or_else(|| {
                    AnalysisError::new("invalid_input", "readout row is outside the result")
                })?
            }
            metric => {
                let exposure = exposure_summary(result, &readout.output, readout.threshold)?;
                match metric {
                    Metric::Auc => exposure.auc,
                    Metric::Cmax => exposure.cmax,
                    Metric::Cmin => exposure.cmin,
                    Metric::Tmax => exposure.tmax,
                    Metric::Endpoint => exposure.endpoint,
                    _ => exposure.above.expect("threshold readouts have a threshold"),
                }
            }
        };
        if !value.is_finite() {
            return fail_code(format!("readout {} is not finite", readout.name), "domain");
        }
        values.push(value);
    }
    Ok(values)
}

/// Index of the readout named `name`.
pub fn position(readouts: &[Readout], name: &str) -> Result<usize> {
    readouts
        .iter()
        .position(|r| r.name == name)
        .ok_or_else(|| AnalysisError::new("invalid_input", format!("unknown readout {name}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readouts_need_their_metric_specific_fields() {
        let error = |value: Value| parse(&value).unwrap_err().message;
        assert!(error(json!([{"output": "cp"}])).contains("needs a row"));
        // A supplied metric must be a string; it does not default to value.
        assert!(error(json!([{"output": "cp", "metric": true, "row": 0}]))
            .contains("metric must be a string"));
        assert!(error(json!([{"output": "cp", "metric": "auc", "row": 2}]))
            .contains("row applies only"));
        assert!(
            error(json!([{"output": "cp", "metric": "time_above_threshold"}]))
                .contains("need a threshold")
        );
        assert!(
            error(json!([{"output": "cp", "row": 1}, {"output": "cp", "row": 1}]))
                .contains("duplicate readout")
        );
        let parsed =
            parse(&json!([{"output": "cp", "row": 3}, {"output": "cp", "metric": "auc"}])).unwrap();
        assert_eq!(parsed[0].name, "cp[3]");
        assert_eq!(parsed[1].name, "cp.auc");
    }

    #[test]
    fn admission_assigns_units_and_checks_rows() {
        let prepared = json!({"result_rows": 4, "exposure_grid_error": null, "time_unit": "h", "outputs": [{"name": "cp", "unit": "mg/L"}]});
        let mut readouts = parse(&json!([
            {"output": "cp", "row": 3}, {"output": "cp", "metric": "auc"}, {"output": "cp", "metric": "tmax"}
        ]))
        .unwrap();
        admit(&mut readouts, &prepared, &[]).unwrap();
        let units: Vec<&str> = readouts.iter().map(|r| r.unit.as_str()).collect();
        assert_eq!(units, ["mg/L", "mg/L * h", "h"]);
        let mut outside = parse(&json!([{"output": "cp", "row": 4}])).unwrap();
        assert!(admit(&mut outside, &prepared, &[])
            .unwrap_err()
            .message
            .contains("outside"));
        let mut unknown = parse(&json!([{"output": "ce", "row": 0}])).unwrap();
        assert!(admit(&mut unknown, &prepared, &[])
            .unwrap_err()
            .message
            .contains("unknown readout output"));
    }
}
