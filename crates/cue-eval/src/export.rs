//! Concrete-value serialization, shared by evaluator and builtin encoders.
use crate::value::{BottomReason, Value, ValueArena, ValueId};
use std::collections::{HashMap, HashSet};

pub fn to_json(arena: &ValueArena, val_id: ValueId) -> Result<serde_json::Value, String> {
    to_json_at_path(arena, val_id, "$")
}

pub(crate) fn to_json_at_path(
    arena: &ValueArena,
    val_id: ValueId,
    path: &str,
) -> Result<serde_json::Value, String> {
    walk(arena, val_id, path).map_err(|failure| report(arena, val_id, path, failure))
}

/// Why export stopped: a bottom keeps its reason, which [`report`] may
/// attribute to the field it arose at.
enum Failure {
    Message(String),
    Bottom { at: String, reason: BottomReason },
}

/// The error export reports, as upstream does: at the field a failure arose
/// at, not one that read it. A bottom read through a reference
/// ([`BottomReason::borrowed`]) is reported where it arose when the exported
/// value holds that field. Any other failure gives way to a definite failure
/// some value read: it is what the readers failed on, often what made this one
/// fail as well - a disjunct eliminated because it read a failure leaves the
/// other disjuncts to fail on their own (odoo's `select: [...(#jobName |
/// #TaskSelector)]` with `#jobs` reading a conflicting component).
fn report(arena: &ValueArena, root: ValueId, path: &str, failure: Failure) -> String {
    let origins = if arena.has_borrowed() {
        Origins::of(arena, root, path)
    } else {
        Origins::default()
    };
    let read = |failure: u64| origins.arose.get(&failure);
    if let Failure::Bottom { reason, .. } = &failure
        && reason.borrowed
        && let Some((at, message)) = read(reason.failure)
    {
        return format!("{at}: {message}");
    }
    let (at, reason) = match failure {
        Failure::Bottom { at, reason } => (at, Some(reason)),
        Failure::Message(message) => (message, None),
    };
    let own = reason.as_ref().map(|reason| reason.failure);
    if let Some((origin, message)) = origins
        .read
        .iter()
        .filter(|&&failure| Some(failure) != own)
        .find_map(|&failure| read(failure))
    {
        return format!("{origin}: {message}");
    }
    match reason {
        Some(reason) if at.is_empty() => format!("cannot export bottom: {reason}"),
        Some(reason) => format!("{at}: {}", reason.message),
        None => at,
    }
}

/// Where each definite failure arose in an exported value, and which ones a
/// reference read, in the order export would meet them. Definitions and
/// hidden fields count: a failure arising there is reported there too.
#[derive(Default)]
struct Origins {
    arose: HashMap<u64, (String, String)>,
    read: Vec<u64>,
}

impl Origins {
    fn of(arena: &ValueArena, root: ValueId, path: &str) -> Self {
        let mut origins = Origins::default();
        let mut seen = HashSet::new();
        let mut stack = vec![(root, path.to_string())];
        while let Some((id, path)) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let child = |label: &str| {
                if path == "$" {
                    label.to_string()
                } else {
                    format!("{path}.{label}")
                }
            };
            match arena.get(id) {
                Some(Value::Bottom(reason)) if reason.kind.is_definite() => {
                    if reason.borrowed {
                        if !origins.read.contains(&reason.failure) {
                            origins.read.push(reason.failure);
                        }
                    } else {
                        let at = std::iter::once(path.as_str())
                            .filter(|path| *path != "$")
                            .chain(reason.path.iter().map(String::as_str))
                            .collect::<Vec<_>>()
                            .join(".");
                        origins
                            .arose
                            .entry(reason.failure)
                            .or_insert((at, reason.message.clone()));
                    }
                }
                Some(Value::List { elements, .. }) => {
                    // Reversed onto the stack, so popped in export order.
                    for (index, &element) in elements.iter().enumerate().rev() {
                        stack.push((element, child(&index.to_string())));
                    }
                }
                _ => {
                    if let Some(s) = arena.fields(id) {
                        let entries: Vec<_> = s
                            .fields
                            .iter()
                            .chain(&s.definitions)
                            .chain(&s.hidden)
                            .map(|(label, entry)| (entry.val, child(label)))
                            .collect();
                        stack.extend(entries.into_iter().rev());
                    }
                }
            }
        }
        origins
    }
}

fn walk(arena: &ValueArena, val_id: ValueId, path: &str) -> Result<serde_json::Value, Failure> {
    match arena.get(val_id) {
        Some(Value::Null) => Ok(serde_json::Value::Null),
        Some(Value::Bool(b)) => Ok(serde_json::Value::Bool(*b)),
        Some(Value::Int(i)) => i.to_string().parse::<serde_json::Number>()
            .map(serde_json::Value::Number).map_err(|error| Failure::Message(error.to_string())),
        Some(Value::Float(f)) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .ok_or_else(|| Failure::Message(format!("non-finite floating-point result at '{path}' exceeds the evaluator's numeric range"))),
        Some(Value::String(s)) => Ok(serde_json::Value::String(s.clone())),
        Some(Value::List { elements, .. }) => {
            let mut arr = Vec::with_capacity(elements.len());
            for (idx, &elem) in elements.iter().enumerate() {
                // Upstream's spelling: `l.0.o`, not `l[0].o`.
                let elem_path = if path == "$" {
                    idx.to_string()
                } else {
                    format!("{path}.{idx}")
                };
                arr.push(walk(arena, elem, &elem_path)?);
            }
            Ok(serde_json::Value::Array(arr))
        }
        Some(Value::Struct(s)) => {
            // A comprehension or dynamic field nothing has decided yet: the
            // struct is incomplete, not one without those fields.
            if let Some(reason) = s.incomplete() {
                return Err(Failure::Message(if path == "$" {
                    format!("incomplete value: {reason}")
                } else {
                    format!("incomplete value at '{path}': {reason}")
                }));
            }
            // A field a closed struct admitted on credit of a declaration
            // that, once decided, did not generate it.
            if let Some(credit) = s.provisional.first() {
                return Err(Failure::Message(if path == "$" {
                    format!("{}: field not allowed", credit.name)
                } else {
                    format!("{path}.{}: field not allowed", credit.name)
                }));
            }
            let mut map = serde_json::Map::new();
            for (k, entry) in &s.fields {
                // An optional field is a constraint on a field that may
                // appear, not a field: `cue export` emits none of them
                // whatever they hold, down to `a?: 1` exporting `{}`. This
                // used to ask instead whether the constraint looked
                // concrete, which let `b?: {x?: int}` through as `{}` and
                // `c?: [...string]` as `[]`.
                if entry.optional {
                    continue;
                }
                let field_path = if path == "$" {
                    k.clone()
                } else {
                    format!("{}.{}", path, k)
                };
                map.insert(k.clone(), walk(arena, entry.val, &field_path)?);
            }
            Ok(serde_json::Value::Object(map))
        }
        Some(Value::Disjunction { branches }) => {
            let allowed = crate::closedness::allowed_branches(arena, branches);
            // Every branch failing reports the first one's failure.
            let Some(&first) = allowed.first() else {
                return walk(arena, branches[0].val, path);
            };
            if allowed.len() == 1 {
                return walk(arena, first.val, path);
            }
            let branches: Vec<_> = allowed.into_iter().cloned().collect();
            let mut defaults = branches.iter().filter(|branch| branch.default);
            let first = defaults.next();
            if defaults.next().is_some() {
                if path == "$" {
                    Err(Failure::Message("cannot export disjunction with ambiguous defaults to JSON".to_string()))
                } else {
                    Err(Failure::Message(format!(
                        "cannot export disjunction with ambiguous defaults at '{path}' to JSON"
                    )))
                }
            } else if let Some(default_branch) = first {
                walk(arena, default_branch.val, path)
            } else if let [branch] = branches.as_slice() {
                walk(arena, branch.val, path)
            } else if path == "$" {
                Err(Failure::Message("cannot export non-concrete disjunction to JSON".to_string()))
            } else {
                Err(Failure::Message(format!(
                    "cannot export non-concrete disjunction at '{path}' to JSON"
                )))
            }
        }
        // Reported as upstream does, at the field that failed: the path export
        // reached it by, then the path inside it where it arose.
        Some(Value::Bottom(b)) => {
            let at = std::iter::once(path)
                .filter(|path| *path != "$")
                .chain(b.path.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(".");
            Err(Failure::Bottom {
                at,
                reason: b.clone(),
            })
        }
        Some(Value::Top) => {
            if path == "$" {
                Err(Failure::Message("cannot export non-concrete top value to JSON".to_string()))
            } else {
                Err(Failure::Message(format!(
                    "cannot export non-concrete top value at '{path}' to JSON"
                )))
            }
        }
        Some(Value::Type(t)) => {
            if path == "$" {
                Err(Failure::Message(format!("cannot export type {t} to JSON")))
            } else {
                Err(Failure::Message(format!("cannot export type {t} at '{path}' to JSON")))
            }
        }
        Some(Value::Bounds { .. }) => {
            if path == "$" {
                Err(Failure::Message("cannot export bound constraint to JSON".to_string()))
            } else {
                Err(Failure::Message(format!(
                    "cannot export bound constraint at '{path}' to JSON"
                )))
            }
        }
        Some(Value::BuiltinValidator { .. }) => {
            if path == "$" {
                Err(Failure::Message("cannot export validator constraint to JSON".to_string()))
            } else {
                Err(Failure::Message(format!(
                    "cannot export validator constraint at '{path}' to JSON"
                )))
            }
        }
        Some(Value::Validators(_)) => {
            if path == "$" {
                Err(Failure::Message("cannot export validator constraints to JSON".to_string()))
            } else {
                Err(Failure::Message(format!(
                    "cannot export validator constraints at '{path}' to JSON"
                )))
            }
        }
        // A required field still holding the lazy node that stops a
        // recursive definition expanding is precisely a structural cycle:
        // the value is infinite. It used to be exported as the internal
        // placeholder string. An *optional* recursive field never reaches
        // here, because the struct arm above drops it first - which is what
        // upstream does with `needs?: [...#Stage]` too.
        Some(Value::RecursiveRef { name, .. }) => {
            let name = name.clone();
            if path == "$" {
                Err(Failure::Message(format!("structural cycle: '{name}'")))
            } else {
                Err(Failure::Message(format!("structural cycle at '{path}': '{name}'")))
            }
        }
        Some(Value::Bytes(b)) => Ok(serde_json::Value::String(crate::binary::base64_encode(b))),
        None => Err(Failure::Message("invalid value id".to_string())),
    }
}

/// Serialize JSON data as YAML without leaking serde_json's private exact-number
/// representation into the document. Numbers outside the YAML serializer's
/// range retain their exact JSON spelling in a YAML 1.2 flow document.
pub fn json_to_yaml(value: &serde_json::Value) -> Result<String, String> {
    if yaml_representable(value) {
        serde_yaml_ng::to_string(&YamlJson(value)).map_err(|error| error.to_string())
    } else {
        serde_json::to_string_pretty(value)
            .map(|mut document| {
                document.push('\n');
                document
            })
            .map_err(|error| error.to_string())
    }
}

enum YamlNumber {
    Signed(i128),
    Unsigned(u128),
    Float(f64),
}

impl YamlNumber {
    fn from_json(number: &serde_json::Number) -> Option<Self> {
        let text = number.to_string();
        if let Ok(n) = text.parse::<i128>() {
            return Some(Self::Signed(n));
        }
        if let Ok(n) = text.parse::<u128>() {
            return Some(Self::Unsigned(n));
        }
        let n = number.as_f64()?;
        // A decimal spelling which would change when serialized as f64 must
        // use the exact flow representation too (including enormous integers).
        (serde_json::Number::from_f64(n)?.to_string() == text).then_some(Self::Float(n))
    }
}

fn yaml_representable(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Number(n) => YamlNumber::from_json(n).is_some(),
        serde_json::Value::Array(values) => values.iter().all(yaml_representable),
        serde_json::Value::Object(fields) => fields.values().all(yaml_representable),
        _ => true,
    }
}

struct YamlJson<'a>(&'a serde_json::Value);

impl serde::Serialize for YamlJson<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self.0 {
            serde_json::Value::Null => serializer.serialize_none(),
            serde_json::Value::Bool(v) => serializer.serialize_bool(*v),
            serde_json::Value::String(v) => serializer.serialize_str(v),
            serde_json::Value::Number(n) => match YamlNumber::from_json(n) {
                Some(YamlNumber::Signed(n)) => serializer.serialize_i128(n),
                Some(YamlNumber::Unsigned(n)) => serializer.serialize_u128(n),
                Some(YamlNumber::Float(n)) => serializer.serialize_f64(n),
                None => Err(serde::ser::Error::custom(
                    "number requires exact JSON flow representation",
                )),
            },
            serde_json::Value::Array(values) => {
                let mut sequence = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    sequence.serialize_element(&YamlJson(value))?;
                }
                sequence.end()
            }
            serde_json::Value::Object(fields) => {
                let mut mapping = serializer.serialize_map(Some(fields.len()))?;
                for (key, value) in fields {
                    mapping.serialize_entry(key, &YamlJson(value))?;
                }
                mapping.end()
            }
        }
    }
}
