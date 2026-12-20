//! What `find` and `count` take: which records, in which order, which part of them. Evaluated here
//! and not in SQL, so that numbers, nulls, missing fields and odd field names mean the same as in
//! JavaScript, and nothing a dashboard writes ever becomes part of a query.

use serde_json::{Map, Value};
use std::cmp::Ordering;

/// More conditions than this in one filter are refused: each is checked against every record.
const MAX_CONDITIONS: usize = 100;
/// How much of a text counts when records are sorted by it.
const KEY_CHARS: usize = 500;
const OPERATORS: &str = "$ne, $gt, $gte, $lt, $lte, $in, $exists, $contains";

#[derive(Debug)]
pub enum Filter {
    All(Vec<Filter>),
    Any(Vec<Filter>),
    Field(String, Test),
}

#[derive(Debug)]
pub enum Test {
    /// `null` also matches a missing field.
    Is(Value),
    Not(Value),
    /// Numbers with numbers and strings with strings; anything else never holds.
    Order(fn(Ordering) -> bool, Value),
    In(Vec<Value>),
    Exists(bool),
    /// A part of a string, or an element of a list.
    Contains(Value),
}

impl Filter {
    /// `null` (nothing given) holds for every record.
    pub fn parse(v: Value) -> Result<Self, String> {
        let mut left = MAX_CONDITIONS;
        match v {
            Value::Null => Ok(Self::All(Vec::new())),
            Value::Object(m) => all(m, &mut left),
            _ => Err("a filter must be an object like {ok: true}".into()),
        }
    }

    pub fn is_everything(&self) -> bool {
        matches!(self, Self::All(of) if of.is_empty())
    }

    pub fn holds(&self, record: &Map<String, Value>) -> bool {
        match self {
            Self::All(of) => of.iter().all(|f| f.holds(record)),
            Self::Any(of) => of.iter().any(|f| f.holds(record)),
            Self::Field(path, test) => test.holds(lookup(record, path)),
        }
    }
}

fn all(m: Map<String, Value>, left: &mut usize) -> Result<Filter, String> {
    let mut out = Vec::new();
    for (key, v) in m {
        let mut one = |test| -> Result<(), String> {
            *left = left
                .checked_sub(1)
                .ok_or_else(|| format!("a filter takes at most {MAX_CONDITIONS} conditions"))?;
            out.push(Filter::Field(key.clone(), test));
            Ok(())
        };
        match v {
            Value::Array(of) if key == "$or" => {
                let of = of.into_iter().map(|f| match f {
                    Value::Object(m) => all(m, left),
                    _ => Err("$or takes a list of filters".into()),
                });
                let of = of.collect::<Result<_, _>>()?;
                out.push(Filter::Any(of));
            }
            _ if key == "$or" => return Err("$or takes a list of filters".into()),
            _ if key.starts_with('$') => {
                return Err(format!(
                    "a filter has no {key}: only $or, and within a field {OPERATORS}"
                ));
            }
            Value::Object(ops) if ops.keys().any(|k| k.starts_with('$')) => {
                for (op, v) in ops {
                    one(test(&op, v)?)?;
                }
            }
            v => one(Test::Is(v))?,
        }
    }
    Ok(Filter::All(out))
}

fn test(op: &str, v: Value) -> Result<Test, String> {
    let order = |holds: fn(Ordering) -> bool| match v {
        Value::Number(_) | Value::String(_) => Ok(Test::Order(holds, v.clone())),
        _ => Err(format!("{op} takes a number or a string")),
    };
    match op {
        "$gt" => order(Ordering::is_gt),
        "$gte" => order(Ordering::is_ge),
        "$lt" => order(Ordering::is_lt),
        "$lte" => order(Ordering::is_le),
        "$ne" => Ok(Test::Not(v)),
        "$contains" => Ok(Test::Contains(v)),
        "$in" => match v {
            Value::Array(of) if of.len() <= 1000 => Ok(Test::In(of)),
            _ => Err("$in takes a list of at most 1000 values".into()),
        },
        "$exists" => match v {
            Value::Bool(b) => Ok(Test::Exists(b)),
            _ => Err("$exists takes true or false".into()),
        },
        _ => Err(format!("a filter has no {op}: only {OPERATORS}")),
    }
}

impl Test {
    fn holds(&self, v: Option<&Value>) -> bool {
        let or_null = v.unwrap_or(&Value::Null);
        match self {
            Self::Is(want) => same(or_null, want),
            Self::Not(want) => !same(or_null, want),
            Self::In(of) => of.iter().any(|want| same(or_null, want)),
            Self::Exists(want) => v.is_some() == *want,
            Self::Order(holds, than) => match (or_null, than) {
                (Value::Number(_), Value::Number(_)) | (Value::String(_), Value::String(_)) => {
                    holds(compare(or_null, than))
                }
                _ => false,
            },
            Self::Contains(want) => match (or_null, want) {
                (Value::String(s), Value::String(part)) => s.contains(part.as_str()),
                (Value::Array(of), want) => of.iter().any(|v| same(v, want)),
                _ => false,
            },
        }
    }
}

/// A dotted path (`meta.os`, `steps.0.ms`). A field whose own name has the dots wins, so
/// `{"a.b": 1}` is found by `a.b`.
pub fn lookup<'a>(record: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    if let Some(v) = record.get(path) {
        return Some(v);
    }
    let (mut head, mut rest) = path.split_once('.')?;
    let mut at = record.get(head)?;
    loop {
        match at {
            Value::Object(m) => return lookup(m, rest),
            Value::Array(of) => {
                let last;
                (head, last) = rest.split_once('.').map_or((rest, true), |(h, r)| {
                    rest = r;
                    (h, false)
                });
                at = of.get(head.parse::<usize>().ok()?)?;
                if last {
                    return Some(at);
                }
            }
            _ => return None,
        }
    }
}

/// Equal as in JavaScript: 1 and 1.0 are, the order of an object's fields doesn't matter.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

/// Any two values: nothing < false < true < numbers < strings < lists and objects.
fn compare(a: &Value, b: &Value) -> Ordering {
    let kind = |v: &Value| match v {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        _ => 4,
    };
    match (a, b) {
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Number(a), Value::Number(b)) => a
            .as_f64()
            .partial_cmp(&b.as_f64())
            .unwrap_or(Ordering::Equal),
        (Value::String(a), Value::String(b)) => a.cmp(b),
        _ => kind(a).cmp(&kind(b)),
    }
}

/// `{sort, limit, offset}`.
#[derive(Debug, Default, PartialEq)]
pub struct Options {
    /// Path and whether it goes down.
    pub sort: Vec<(String, bool)>,
    pub limit: Option<usize>,
    pub offset: usize,
}

impl Options {
    pub fn parse(v: Value) -> Result<Self, String> {
        let mut out = Self::default();
        let m = match v {
            Value::Null => return Ok(out),
            Value::Object(m) => m,
            _ => return Err("find's options must be an object like {sort: \"-at\"}".into()),
        };
        let number = |key: &str, v: &Value| {
            v.as_u64()
                .map(|n| n as usize)
                .ok_or_else(|| format!("{key} must be a whole number, 0 or more"))
        };
        for (key, v) in m {
            match (key.as_str(), v) {
                ("sort" | "limit" | "offset", Value::Null) => {}
                ("limit", v) => out.limit = Some(number("limit", &v)?),
                ("offset", v) => out.offset = number("offset", &v)?,
                ("sort", v) => {
                    let of = match v {
                        Value::Array(of) if of.len() <= 10 => of,
                        one => vec![one],
                    };
                    for field in of {
                        let Value::String(s) = field else {
                            return Err("sort takes a field (\"at\", \"-at\" for the newest first) or a list of at most 10".into());
                        };
                        out.sort.push(match s.strip_prefix('-') {
                            Some(s) => (s.into(), true),
                            None => (s, false),
                        });
                    }
                }
                _ => {
                    return Err(format!(
                        "find has no option {key}: only sort, limit and offset"
                    ));
                }
            }
        }
        Ok(out)
    }

    /// What `record` is sorted by, small: it is kept for every record. Lists and objects are all alike
    /// to [`compare`], and of a long text the beginning decides.
    pub fn key(&self, record: &Map<String, Value>) -> Vec<Value> {
        let of = self.sort.iter();
        of.map(|(path, _)| match lookup(record, path) {
            Some(Value::Array(_) | Value::Object(_)) => Value::Array(Vec::new()),
            Some(Value::String(s)) => s.chars().take(KEY_CHARS).collect::<String>().into(),
            v => v.cloned().unwrap_or_default(),
        })
        .collect()
    }

    pub fn order(&self, a: &[Value], b: &[Value]) -> Ordering {
        let pairs = a.iter().zip(b).zip(&self.sort);
        pairs.fold(Ordering::Equal, |so_far, ((a, b), (_, down))| {
            so_far.then_with(|| {
                let o = compare(a, b);
                if *down { o.reverse() } else { o }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn holds(filter: Value, record: Value) -> bool {
        let Value::Object(record) = record else {
            panic!()
        };
        Filter::parse(filter).unwrap().holds(&record)
    }

    #[test]
    fn filters() {
        let r = json!({
            "test": "log \"in\"", "ok": true, "ms": 12, "none": null, "n": 1.0,
            "meta": {"os": "nix", "deep": {"x": 1}}, "tags": ["a", {"k": 2}],
            "a.b": 5, "x.y": {"z": 6}, "o'k": "'; DROP TABLE records; --",
        });
        for (filter, want) in [
            (json!(null), true),
            (json!({}), true),
            (json!({"test": "log \"in\""}), true),
            (json!({"ok": true}), true),
            // true is not 1, "12" is not 12.
            (json!({"ok": 1}), false),
            (json!({"ms": "12"}), false),
            (json!({"ms": 12.0, "n": 1}), true),
            (json!({"ms": 12, "ok": false}), false),
            (json!({"meta.os": "nix"}), true),
            (json!({"meta.deep.x": 1}), true),
            (json!({"meta.os.x": "nix"}), false),
            (json!({"meta": {"deep": {"x": 1.0}, "os": "nix"}}), true),
            (json!({"meta": {"os": "nix"}}), false),
            (json!({"tags.0": "a", "tags.1.k": 2}), true),
            (json!({"tags.2": null, "tags.x": null}), true),
            (json!({"a.b": 5}), true),
            (json!({"x.y": {"z": 6}}), true),
            (json!({"o'k": {"$contains": "DROP"}}), true),
            (json!({"": 1}), false),
            (json!({".": null, "..": null, "meta.": null}), true),
            (json!({"none": null, "missing": null}), true),
            (json!({"none": {"$exists": true}}), true),
            (json!({"missing": {"$exists": false}}), true),
            (json!({"missing": {"$exists": true}}), false),
            (json!({"missing": {"$ne": 1}}), true),
            (json!({"missing": {"$ne": null}}), false),
            (json!({"ms": {"$gt": 11, "$lte": 12}}), true),
            (json!({"ms": {"$gt": 12}}), false),
            (json!({"ms": {"$lt": "a"}}), false),
            (json!({"none": {"$lt": 1}}), false),
            (json!({"missing": {"$gte": 0}}), false),
            (json!({"meta.os": {"$gte": "a", "$lt": "o"}}), true),
            (json!({"ms": {"$in": [1, 12]}}), true),
            (json!({"missing": {"$in": [null]}}), true),
            (json!({"ms": {"$in": []}}), false),
            (json!({"tags": {"$contains": {"k": 2}}}), true),
            (json!({"tags": {"$contains": "b"}}), false),
            (json!({"ms": {"$contains": 1}}), false),
            (json!({"$or": [{"ms": 1}, {"ok": true}]}), true),
            (json!({"$or": [{"ms": 1}, {"ok": false}]}), false),
            (json!({"$or": []}), false),
            (json!({"ms": 1, "$or": [{"ok": true}]}), false),
        ] {
            assert_eq!(holds(filter.clone(), r.clone()), want, "{filter}");
        }
    }

    #[test]
    fn wrong_filters_say_why() {
        let many: Vec<_> = (0..101).map(|i| json!({"a": i})).collect();
        for (filter, why) in [
            (json!([]), "must be an object"),
            (json!("x"), "must be an object"),
            (json!({"$where": 1}), "no $where"),
            (json!({"a": {"$like": 1}}), "no $like"),
            (json!({"a": {"$gt": 1, "b": 1}}), "no b"),
            (json!({"a": {"$gt": null}}), "$gt takes"),
            (json!({"a": {"$in": 1}}), "$in takes"),
            (json!({"a": {"$exists": 1}}), "$exists takes"),
            (json!({"$or": {}}), "$or takes"),
            (json!({"$or": [1]}), "$or takes"),
            (json!({"$or": many}), "at most 100"),
        ] {
            let e = Filter::parse(filter.clone()).unwrap_err();
            assert!(e.contains(why), "{filter}: {e}");
        }
        for (options, why) in [
            (json!(1), "must be an object"),
            (json!({"limit": -1}), "limit must be"),
            (json!({"offset": 1.5}), "offset must be"),
            (json!({"sort": {"at": 1}}), "sort takes"),
            (json!({"order": "at"}), "no option order"),
        ] {
            let e = Options::parse(options.clone()).unwrap_err();
            assert!(e.contains(why), "{options}: {e}");
        }
    }

    #[test]
    fn mixed_values_have_an_order() {
        let o = Options::parse(json!({"sort": "v"})).unwrap();
        let sorted = [
            json!(null),
            json!(false),
            json!(true),
            json!(-1),
            json!(0.5),
            json!(2),
            json!("10"),
            json!("9"),
            json!([]),
        ];
        for w in sorted.windows(2) {
            assert!(o.order(&w[..1], &w[1..]).is_lt(), "{w:?}");
        }
    }
}
