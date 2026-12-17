//! Bounded parameter distributions for sampling analyses and Bayesian priors.
//!
//! Every distribution lives on `[lower, upper]`. Its working scale is the
//! natural value for `uniform` and `normal`, and the natural logarithm for
//! `log_uniform` and `lognormal`. On that scale the distribution is uniform
//! or a normal truncated to the bounds. Quantiles map open-interval uniforms
//! through the inverse truncated CDF, so any uniform design can be used.
use super::common::*;
use super::stats::{ndtr, ndtri};
use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Uniform,
    LogUniform,
    Normal { mean: f64, sd: f64 },
    LogNormal { median: f64, sd_log: f64 },
}

/// One bounded parameter and its distribution.
#[derive(Clone, Debug)]
pub struct Distribution {
    pub spec: Spec,
    pub shape: Shape,
    /// Bounds on the working scale.
    low: f64,
    high: f64,
    /// Normal CDF of the standardized bounds; unused for uniform shapes.
    cdf_low: f64,
    cdf_high: f64,
}

impl Distribution {
    pub fn new(spec: Spec, shape: Shape) -> Result<Self> {
        let name = spec.name.clone();
        let log = matches!(shape, Shape::LogUniform | Shape::LogNormal { .. });
        if log && !(spec.lower > 0.0) {
            return fail(format!(
                "{name} uses a logarithmic distribution and needs a positive lower bound"
            ));
        }
        let (low, high) = if log {
            (spec.lower.ln(), spec.upper.ln())
        } else {
            (spec.lower, spec.upper)
        };
        // Sampling and the posterior's logit transform use the width of the
        // working interval, so it must be representable.
        if !(high - low).is_finite() {
            return fail(format!(
                "{name} bounds are too far apart to sample: the width of [{}, {}] is not a finite number",
                spec.lower, spec.upper
            ));
        }
        if !(high > low) {
            // Distinct positive bounds can share a logarithm.
            return fail(format!(
                "{name} bounds [{}, {}] are too close to sample on the distribution's scale",
                spec.lower, spec.upper
            ));
        }
        let mut distribution = Self {
            spec,
            shape,
            low,
            high,
            cdf_low: 0.0,
            cdf_high: 1.0,
        };
        if let Some((center, scale)) = distribution.normal() {
            if !(scale > 0.0) || !scale.is_finite() || !center.is_finite() {
                return fail(format!(
                    "{name} normal and lognormal distributions need a finite center and positive spread"
                ));
            }
            if !((low - center).is_finite() && (high - center).is_finite()) {
                return fail(format!(
                    "{name} bounds are too far from the distribution's center to standardize"
                ));
            }
            distribution.cdf_low = ndtr((low - center) / scale);
            distribution.cdf_high = ndtr((high - center) / scale);
            if !(distribution.cdf_high - distribution.cdf_low > 1e-12) {
                return fail(format!(
                    "{name} bounds hold almost no mass of its distribution; widen the bounds or move the center"
                ));
            }
        }
        Ok(distribution)
    }

    /// Center and scale on the working scale of a (log)normal shape.
    fn normal(&self) -> Option<(f64, f64)> {
        match self.shape {
            Shape::Normal { mean, sd } => Some((mean, sd)),
            Shape::LogNormal { median, sd_log } => Some((median.ln(), sd_log)),
            _ => None,
        }
    }

    pub fn logarithmic(&self) -> bool {
        matches!(self.shape, Shape::LogUniform | Shape::LogNormal { .. })
    }

    /// Working-scale bounds.
    pub fn working_bounds(&self) -> (f64, f64) {
        (self.low, self.high)
    }

    pub fn to_working(&self, x: f64) -> f64 {
        if self.logarithmic() {
            x.ln()
        } else {
            x
        }
    }

    pub fn value_at_working(&self, y: f64) -> f64 {
        let x = if self.logarithmic() { y.exp() } else { y };
        // Rounding in exp/ln may step just outside a bound.
        x.clamp(self.spec.lower, self.spec.upper)
    }

    /// Value at cumulative probability `u` in (0, 1).
    pub fn quantile(&self, u: f64) -> f64 {
        let y = match self.normal() {
            None => self.low + u * (self.high - self.low),
            Some((center, scale)) => {
                let p = self.cdf_low + u * (self.cdf_high - self.cdf_low);
                (center + scale * ndtri(p)).clamp(self.low, self.high)
            }
        };
        self.value_at_working(y)
    }

    /// Log density on the working scale, up to an additive constant.
    /// Zero for uniform shapes; `-inf` outside the bounds.
    pub fn log_density_working(&self, y: f64) -> f64 {
        if !(self.low..=self.high).contains(&y) {
            return f64::NEG_INFINITY;
        }
        match self.normal() {
            None => 0.0,
            Some((center, scale)) => {
                let z = (y - center) / scale;
                -0.5 * z * z
            }
        }
    }

    pub fn median(&self) -> f64 {
        self.quantile(0.5)
    }

    pub fn describe(&self) -> Value {
        let mut record = json!({
            "name": self.spec.name,
            "unit": self.spec.unit,
            "lower": self.spec.lower,
            "upper": self.spec.upper,
            "path": self.spec.path,
        });
        record["distribution"] = match self.shape {
            Shape::Uniform => json!({"kind": "uniform"}),
            Shape::LogUniform => json!({"kind": "log_uniform"}),
            Shape::Normal { mean, sd } => json!({"kind": "normal", "mean": mean, "sd": sd}),
            Shape::LogNormal { median, sd_log } => {
                json!({"kind": "lognormal", "median": median, "sd_log": sd_log})
            }
        };
        record
    }
}

fn shape(name: &str, value: Option<&Value>) -> Result<Shape> {
    let Some(value) = value else {
        return Ok(Shape::Uniform);
    };
    let Some(object) = value.as_object() else {
        return fail(format!("{name}.distribution must be an object with a kind"));
    };
    let kind = object.get("kind").and_then(Value::as_str).unwrap_or("");
    let keys: &[&str] = match kind {
        "uniform" | "log_uniform" => &["kind"],
        "normal" => &["kind", "mean", "sd"],
        "lognormal" => &["kind", "median", "sd_log"],
        _ => {
            return fail(format!(
                "{name}.distribution.kind must be uniform, log_uniform, normal or lognormal"
            ))
        }
    };
    if let Some(key) = object.keys().find(|k| !keys.contains(&k.as_str())) {
        return fail(format!(
            "{name}.distribution of kind {kind} does not accept {key}"
        ));
    }
    let number = |key: &str| finite(object.get(key), &format!("{name}.distribution.{key}"));
    Ok(match kind {
        "uniform" => Shape::Uniform,
        "log_uniform" => Shape::LogUniform,
        "normal" => Shape::Normal {
            mean: number("mean")?,
            sd: number("sd")?,
        },
        _ => {
            let median = number("median")?;
            if !(median > 0.0) {
                return fail(format!("{name}.distribution.median must be positive"));
            }
            Shape::LogNormal {
                median,
                sd_log: number("sd_log")?,
            }
        }
    })
}

/// Parse `[{name, lower, upper, unit, path?, distribution?, initial?}]`.
///
/// The distribution defaults to uniform on the bounds. `initial` is accepted
/// only when `allow_initial` is set; otherwise, and when omitted, the bound
/// run uses the distribution's median.
pub fn parse(parameters: &Value, allow_initial: bool) -> Result<Vec<Distribution>> {
    let Some(items) = parameters.as_array() else {
        return fail("parameters must be an array of named bounded distributions");
    };
    let mut plain = Vec::with_capacity(items.len());
    let mut shapes = Vec::with_capacity(items.len());
    for item in items {
        let Some(object) = item.as_object() else {
            return fail("parameters must be an array of named bounded distributions");
        };
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if object.contains_key("initial") && !allow_initial {
            return fail(format!(
                "{name}.initial is not used by this analysis; describe the parameter by its bounds and distribution"
            ));
        }
        shapes.push(shape(&name, object.get("distribution"))?);
        let mut copy: Map<String, Value> = object.clone();
        copy.remove("distribution");
        plain.push(copy);
    }
    // Validate names, bounds, units and paths once, through the shared parser,
    // with a provisional in-bounds initial value where none was given.
    let provisional: Vec<Value> = plain
        .iter()
        .map(|object| {
            let mut object = object.clone();
            if !object.contains_key("initial") {
                if let (Some(lower), Some(upper)) = (
                    object.get("lower").and_then(Value::as_f64),
                    object.get("upper").and_then(Value::as_f64),
                ) {
                    object.insert("initial".into(), json!(lower / 2.0 + upper / 2.0));
                }
            }
            Value::Object(object)
        })
        .collect();
    let specs = parameter_specs(&Value::Array(provisional))?;
    specs
        .into_iter()
        .zip(shapes)
        .zip(&plain)
        .map(|((mut spec, shape), object)| {
            let explicit = object.contains_key("initial");
            let initial = spec.initial;
            let mut distribution = Distribution::new(spec.clone(), shape)?;
            spec.initial = if explicit {
                initial
            } else {
                distribution.median()
            };
            distribution.spec = spec;
            Ok(distribution)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(distribution: Value) -> Distribution {
        parse(
            &json!([{"name": "k", "lower": 0.5, "upper": 8.0, "unit": "1/h", "distribution": distribution}]),
            false,
        )
        .unwrap()
        .remove(0)
    }

    #[test]
    fn quantiles_invert_the_closed_form_cdfs() {
        let uniform = one(json!({"kind": "uniform"}));
        assert!((uniform.quantile(0.25) - (0.5 + 0.25 * 7.5)).abs() < 1e-14);
        let log = one(json!({"kind": "log_uniform"}));
        // Median of a log-uniform is the geometric mean of the bounds.
        assert!((log.median() - 2.0).abs() < 1e-12);
        // Truncated normal: F(x) = (Phi((x-m)/s) - Phi(a)) / (Phi(b) - Phi(a)).
        let normal = one(json!({"kind": "normal", "mean": 2.0, "sd": 3.0}));
        let (a, b) = (ndtr((0.5 - 2.0) / 3.0), ndtr((8.0 - 2.0) / 3.0));
        for u in [0.01, 0.3, 0.5, 0.9, 0.999] {
            let x = normal.quantile(u);
            let cdf = (ndtr((x - 2.0) / 3.0) - a) / (b - a);
            assert!((cdf - u).abs() < 1e-10, "u={u} cdf={cdf}");
        }
        let lognormal = one(json!({"kind": "lognormal", "median": 2.0, "sd_log": 0.4}));
        assert!((lognormal.median() - 2.0).abs() < 1e-9);
        assert!(lognormal.quantile(1e-12) >= 0.5 && lognormal.quantile(1.0 - 1e-12) <= 8.0);
    }

    #[test]
    fn admission_rejects_ill_posed_distributions() {
        let bad = |parameters: Value, allow_initial: bool| {
            parse(&parameters, allow_initial).unwrap_err().message
        };
        assert!(bad(json!([{"name": "k", "lower": 0.0, "upper": 1.0, "unit": "1", "distribution": {"kind": "log_uniform"}}]), false).contains("positive lower bound"));
        assert!(bad(
            json!([{"name": "k", "lower": -1e308, "upper": 1e308, "unit": "1"}]),
            false
        )
        .contains("too far apart"));
        let next = f64::from_bits(1e300_f64.to_bits() + 1);
        assert!(bad(json!([{"name": "k", "lower": 1e300, "upper": next, "unit": "1", "distribution": {"kind": "log_uniform"}}]), false).contains("too close"));
        assert!(bad(json!([{"name": "k", "lower": 0.0, "upper": 1e308, "unit": "1", "distribution": {"kind": "normal", "mean": -1e308, "sd": 1e308}}]), false).contains("standardize"));
        assert!(bad(json!([{"name": "k", "lower": 0.0, "upper": 1.0, "unit": "1", "distribution": {"kind": "normal", "mean": 50.0, "sd": 0.1}}]), false).contains("almost no mass"));
        assert!(bad(json!([{"name": "k", "lower": 0.0, "upper": 1.0, "unit": "1", "distribution": {"kind": "normal", "mean": 0.5}}]), false).contains("distribution.sd"));
        assert!(bad(json!([{"name": "k", "lower": 0.0, "upper": 1.0, "unit": "1", "distribution": {"kind": "uniform", "sd": 1}}]), false).contains("does not accept sd"));
        assert!(bad(
            json!([{"name": "k", "lower": 0.0, "upper": 1.0, "unit": "1", "initial": 0.5}]),
            false
        )
        .contains("initial is not used"));
        let with_initial = parse(
            &json!([{"name": "k", "lower": 0.0, "upper": 1.0, "unit": "1", "initial": 0.2}]),
            true,
        )
        .unwrap();
        assert_eq!(with_initial[0].spec.initial, 0.2);
    }
}
