//! Random number providers and vertical anchors found all over the data. Parsing gives `None` for unknown types.
use crate::rng::Rng;
use serde_json::Value;

/// Entries with weights.
#[derive(Clone, Debug)]
pub struct Weighted<T>(Vec<(T, i32)>, i32);

impl<T> Weighted<T> {
    pub fn parse(j: &Value, f: impl Fn(&Value) -> Option<T>) -> Option<Self> {
        let v: Vec<(T, i32)> =
            j.as_array()?.iter().map(|e| Some((f(&e["data"])?, e["weight"].as_i64().unwrap_or(1) as i32))).collect::<Option<_>>()?;
        let total = v.iter().map(|e| e.1).sum();
        (total > 0).then_some(Self(v, total))
    }
    pub fn all(&self) -> impl Iterator<Item = &T> {
        self.0.iter().map(|e| &e.0)
    }
    pub fn pick(&self, r: &mut Rng) -> &T {
        let mut n = r.int(self.1);
        for (t, w) in &self.0 {
            n -= w;
            if n < 0 {
                return t;
            }
        }
        unreachable!()
    }
}

#[derive(Clone, Debug)]
pub enum IntP {
    Const(i32),
    Uniform(i32, i32),
    Biased(i32, i32),
    VeryBiased(i32, i32),
    Trapezoid(i32, i32, i32),
    Normal(f32, f32, i32, i32),
    Clamped(Box<IntP>, i32, i32),
    Weighted(Weighted<IntP>),
}

impl IntP {
    pub fn parse(j: &Value) -> Option<Self> {
        if let Some(n) = j.as_i64() {
            return Some(IntP::Const(n as i32));
        }
        let int = |k: &str| j[k].as_i64().map(|v| v as i32);
        let lo = int("min_inclusive").or(int("min")).unwrap_or(0);
        let hi = int("max_inclusive").or(int("max")).unwrap_or(0);
        Some(match j["type"].as_str()? {
            "constant" => IntP::Const(int("value")?),
            "uniform" => IntP::Uniform(lo, hi),
            "biased_to_bottom" => IntP::Biased(lo, hi),
            "very_biased_to_bottom" => IntP::VeryBiased(lo, hi),
            "trapezoid" => IntP::Trapezoid(lo, hi, int("plateau").unwrap_or(0)),
            "clamped_normal" => IntP::Normal(float(&j["mean"]), float(&j["deviation"]), lo, hi),
            "clamped" => IntP::Clamped(Box::new(Self::parse(&j["source"])?), lo, hi),
            "weighted_list" => IntP::Weighted(Weighted::parse(&j["distribution"], Self::parse)?),
            _ => return None,
        })
    }
    pub fn get(&self, r: &mut Rng) -> i32 {
        match self {
            IntP::Const(v) => *v,
            IntP::Uniform(lo, hi) => r.range(*lo, *hi),
            IntP::Biased(lo, hi) => {
                let n = r.int(hi - lo + 1) + 1;
                lo + r.int(n)
            }
            IntP::VeryBiased(lo, hi) => {
                let n = r.int(hi - lo + 1) + 1;
                let n = r.int(n) + 1;
                lo + r.int(n)
            }
            IntP::Trapezoid(lo, hi, flat) => trapezoid(r, *lo, *hi, *flat),
            IntP::Normal(mean, dev, lo, hi) => (mean + r.gaussian() as f32 * dev).clamp(*lo as f32, *hi as f32) as i32,
            IntP::Clamped(s, lo, hi) => s.get(r).clamp(*lo, *hi),
            IntP::Weighted(w) => w.pick(r).get(r),
        }
    }
    pub fn max(&self) -> i32 {
        match self {
            IntP::Const(v) => *v,
            IntP::Uniform(_, hi)
            | IntP::Biased(_, hi)
            | IntP::VeryBiased(_, hi)
            | IntP::Trapezoid(_, hi, _)
            | IntP::Normal(.., hi)
            | IntP::Clamped(.., hi) => *hi,
            IntP::Weighted(w) => w.0.iter().map(|e| e.0.max()).max().unwrap_or(0),
        }
    }
}

fn trapezoid(r: &mut Rng, lo: i32, hi: i32, flat: i32) -> i32 {
    if flat == 0 && hi == -lo {
        return r.int(hi + 1) - r.int(hi + 1);
    }
    let range = hi - lo;
    if flat >= range {
        return r.range(lo, hi);
    }
    let start = (range - flat) / 2;
    lo + r.range(0, range - start) + r.range(0, start)
}

pub fn float(j: &Value) -> f32 {
    j.as_f64().unwrap_or(0.0) as f32
}

#[derive(Clone, Debug)]
pub enum FloatP {
    Const(f32),
    Uniform(f32, f32),
    Trapezoid(f32, f32, f32),
    Normal(f32, f32, f32, f32),
}

impl FloatP {
    pub fn parse(j: &Value) -> Option<Self> {
        if j.is_number() {
            return Some(FloatP::Const(float(j)));
        }
        let f = |k: &str| float(&j[k]);
        Some(match j["type"].as_str()? {
            "constant" => FloatP::Const(f("value")),
            "uniform" => FloatP::Uniform(f("min_inclusive"), f("max_exclusive")),
            "trapezoid" => FloatP::Trapezoid(f("min"), f("max"), f("plateau")),
            "clamped_normal" => FloatP::Normal(f("mean"), f("deviation"), f("min"), f("max")),
            _ => return None,
        })
    }
    pub fn get(&self, r: &mut Rng) -> f32 {
        match *self {
            FloatP::Const(v) => v,
            FloatP::Uniform(lo, hi) => lo + r.float() * (hi - lo),
            FloatP::Trapezoid(lo, hi, flat) => {
                let start = (hi - lo - flat) / 2.0;
                let end = hi - lo - start;
                lo + r.float() * end + r.float() * start
            }
            FloatP::Normal(mean, dev, lo, hi) => (mean + r.gaussian() as f32 * dev).clamp(lo, hi),
        }
    }
}

/// Vertical extent of the generated part of a dimension.
#[derive(Clone, Copy, Debug)]
pub struct Heights {
    pub min: i32,
    /// Topmost block.
    pub max: i32,
    pub sea: i32,
}

pub fn anchor(j: &Value, h: Heights) -> Option<i32> {
    let (k, v) = j.as_object()?.iter().next()?;
    let v = v.as_i64()? as i32;
    Some(match k.as_str() {
        "absolute" => v,
        "above_bottom" => h.min + v,
        "below_top" => h.max - v,
        "relative_to_sea_level" => h.sea + v,
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub enum HeightP {
    Const(i32),
    Uniform(i32, i32),
    Biased(i32, i32, i32),
    VeryBiased(i32, i32, i32),
    Trapezoid(i32, i32, i32),
    Weighted(Weighted<HeightP>),
}

impl HeightP {
    pub fn parse(j: &Value, h: Heights) -> Option<Self> {
        if let Some(y) = anchor(j, h) {
            return Some(HeightP::Const(y));
        }
        let ty = j["type"].as_str()?;
        if ty == "constant" {
            return Some(HeightP::Const(anchor(&j["value"], h)?));
        }
        if ty == "weighted_list" {
            return Some(HeightP::Weighted(Weighted::parse(&j["distribution"], |j| Self::parse(j, h))?));
        }
        let (lo, hi) = (anchor(&j["min_inclusive"], h)?, anchor(&j["max_inclusive"], h)?);
        let int = |k: &str, d| j[k].as_i64().unwrap_or(d) as i32;
        Some(match ty {
            _ if lo > hi => HeightP::Const(lo),
            "uniform" => HeightP::Uniform(lo, hi),
            "biased_to_bottom" | "very_biased_to_bottom" if hi - lo - int("inner", 1) < 0 => HeightP::Const(lo),
            "biased_to_bottom" => HeightP::Biased(lo, hi, int("inner", 1)),
            "very_biased_to_bottom" => HeightP::VeryBiased(lo, hi, int("inner", 1)),
            "trapezoid" => HeightP::Trapezoid(lo, hi, int("plateau", 0)),
            _ => return None,
        })
    }
    pub fn get(&self, r: &mut Rng) -> i32 {
        match self {
            HeightP::Const(y) => *y,
            HeightP::Uniform(lo, hi) => r.range(*lo, *hi),
            HeightP::Biased(lo, hi, inner) => {
                let n = r.int(hi - lo - inner + 1);
                lo + r.int(n + inner)
            }
            HeightP::VeryBiased(lo, hi, inner) => {
                let between = |r: &mut Rng, a: i32, b: i32| if a >= b { a } else { r.range(a, b) };
                let y = between(r, lo + inner, *hi);
                let y = between(r, *lo, y - 1);
                between(r, *lo, y - 1 + inner)
            }
            HeightP::Trapezoid(lo, hi, flat) => {
                let range = hi - lo;
                if *flat >= range {
                    return r.range(*lo, *hi);
                }
                let start = (range - flat) / 2;
                lo + r.range(0, range - start) + r.range(0, start)
            }
            HeightP::Weighted(w) => w.pick(r).get(r),
        }
    }
}
