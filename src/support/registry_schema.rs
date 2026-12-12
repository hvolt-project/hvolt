// registry_schema: render the shape tables into JSON Schema (draft 2020-12 subset) and keep
// both rendered schemas and live payloads honest.
//
// Hand-written, no codegen and no new dependency: the renderer is a pure function over
// `shapes`, and validation reuses the `jsonschema` crate already in the tree (same API as
// `build::artifacts::module_check`). A schema here is a gate, not documentation: `validate` is
// what a self-contained test calls to prove a payload still satisfies its row.

use serde_json::{json, Map, Value};

use crate::support::registry;
use crate::support::result::EVENT_SCHEMA_V1;
use crate::support::shapes::{self, EventSpec, Presence, Shape, Ty};

/// Render one shape into a self-contained schema: the shape's own object at the root, every
/// shape it (transitively) references under `$defs`.
pub fn render(shape: &Shape) -> Value {
    let mut defs = Map::new();
    let mut out = shape_body(shape, &mut defs);
    out.insert(
        "$schema".to_string(),
        json!("https://json-schema.org/draft/2020-12/schema"),
    );
    out.insert(
        "$id".to_string(),
        json!(format!("hvolt.data/{}/v1", shape.id)),
    );
    if !defs.is_empty() {
        out.insert("$defs".to_string(), Value::Object(defs));
    }
    Value::Object(out)
}

/// Render one event line: the `schema`/`type` members the result contract pins, then the
/// event's own fields.
pub fn render_event(event: &EventSpec) -> Value {
    let mut defs = Map::new();
    let mut properties = Map::new();
    properties.insert("schema".to_string(), json!({ "const": EVENT_SCHEMA_V1 }));
    properties.insert("type".to_string(), json!({ "const": event.id }));
    let mut required = vec![json!("schema"), json!("type")];
    for field in event.fields {
        properties.insert(
            field.name.to_string(),
            field_schema(field.ty, field.presence, &mut defs),
        );
        if field.presence == Presence::Required {
            required.push(json!(field.name));
        }
    }
    let mut out = Map::new();
    out.insert(
        "$schema".to_string(),
        json!("https://json-schema.org/draft/2020-12/schema"),
    );
    out.insert(
        "$id".to_string(),
        json!(format!("hvolt.event/{}/v1", event.id)),
    );
    out.insert("description".to_string(), json!(event.doc));
    out.insert("type".to_string(), json!("object"));
    out.insert("properties".to_string(), Value::Object(properties));
    out.insert("required".to_string(), Value::Array(required));
    out.insert("additionalProperties".to_string(), json!(false));
    if !defs.is_empty() {
        out.insert("$defs".to_string(), Value::Object(defs));
    }
    Value::Object(out)
}

/// Every data shape, rendered, in registration order.
pub fn all() -> Vec<(&'static str, Value)> {
    shapes::shapes()
        .iter()
        .map(|shape| (shape.id, render(shape)))
        .collect()
}

/// The schema face of one command: its rendered data schema (or `null`) and the rendered
/// schema of every event it may emit. Unknown paths resolve to nothing.
pub fn for_command(path: &str) -> Option<Value> {
    // A flag mode is not a command, so it has no events and no `path` in the clap tree; what it
    // does have is the payload shape its flag produces and the command it belongs to.
    if let Some(mode) = registry::mode(path) {
        let data = mode.data.and_then(shapes::shape).map(render);
        return Some(json!({
            "path": mode.path,
            "command": mode.mode,
            "about": registry::about_for(mode.path),
            "support": mode.support.as_str(),
            "data": data,
            "events": [],
        }));
    }
    let row = registry::spec(path)?;
    let data = row.data.and_then(shapes::shape).map(render);
    let events: Vec<Value> = row
        .events
        .iter()
        .filter_map(|id| shapes::event(id))
        .map(render_event)
        .collect();
    Some(json!({
        "path": row.path,
        "about": registry::about_for(row.path),
        "support": row.support.as_str(),
        "data": data,
        "events": events,
    }))
}

/// Validate a JSON instance against a rendered schema. Every `iter_errors` finding is kept, so
/// one call reports the whole drift, not its first line.
pub fn validate(instance: &Value, schema: &Value) -> Result<(), Vec<String>> {
    let validator = jsonschema::validator_for(schema)
        .map_err(|error| vec![format!("build a validator: {error}")])?;
    let problems: Vec<String> = validator
        .iter_errors(instance)
        .map(|error| format!("{}: {error}", error.instance_path()))
        .collect();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Every rendered schema — data shapes and event lines — must compile with the real validator.
/// A renderer bug surfaces here, not in a consumer that got a schema it cannot use.
pub fn schemas_compile() -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    let schemas = all()
        .into_iter()
        .map(|(id, schema)| (format!("shape {id}"), schema))
        .chain(
            shapes::events()
                .iter()
                .map(|event| (format!("event {}", event.id), render_event(event))),
        );
    for (name, schema) in schemas {
        if let Err(error) = jsonschema::validator_for(&schema) {
            problems.push(format!("{name}: {error}"));
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// The object body of a shape, without `$id`/`$schema` — used both at the root and under
/// `$defs`. `additionalProperties: false` is the point: an undeclared key is drift, not data.
fn shape_body(shape: &Shape, defs: &mut Map<String, Value>) -> Map<String, Value> {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for field in shape.fields {
        properties.insert(
            field.name.to_string(),
            field_schema(field.ty, field.presence, defs),
        );
        if field.presence == Presence::Required {
            required.push(json!(field.name));
        }
    }
    let mut out = Map::new();
    out.insert("type".to_string(), json!("object"));
    out.insert("description".to_string(), json!(shape.doc));
    out.insert("properties".to_string(), Value::Object(properties));
    out.insert("required".to_string(), Value::Array(required));
    out.insert("additionalProperties".to_string(), json!(false));
    out
}

/// One field's schema, collecting `$defs` for `Ref`/`RefList` on the way.
fn field_schema(ty: Ty, presence: Presence, defs: &mut Map<String, Value>) -> Value {
    let base = match ty {
        Ty::Str => json!({ "type": "string" }),
        Ty::Bool => json!({ "type": "boolean" }),
        Ty::UInt => json!({ "type": "integer", "minimum": 0 }),
        Ty::Int => json!({ "type": "integer" }),
        Ty::Obj => json!({ "type": "object" }),
        Ty::StrList => json!({ "type": "array", "items": { "type": "string" } }),
        Ty::UIntList => json!({ "type": "array", "items": { "type": "integer", "minimum": 0 } }),
        Ty::Ref(id) => {
            collect_def(id, defs);
            json!({ "$ref": format!("#/$defs/{id}") })
        }
        Ty::RefList(id) => {
            collect_def(id, defs);
            json!({ "type": "array", "items": { "$ref": format!("#/$defs/{id}") } })
        }
    };
    match presence {
        Presence::Required | Presence::Optional => base,
        Presence::Nullable => {
            // A nullable reference composes with `anyOf`; a nullable primitive widens `type`.
            match base.get("type") {
                Some(Value::Array(members)) => {
                    let mut members = members.clone();
                    members.push(json!("null"));
                    let mut out = base.clone();
                    out["type"] = Value::Array(members);
                    out
                }
                Some(single) => {
                    let mut out = base.clone();
                    out["type"] = json!([single, "null"]);
                    out
                }
                None => json!({ "anyOf": [base, { "type": "null" }] }),
            }
        }
    }
}

/// Put one shape under `$defs` (and its own references after it), once.
fn collect_def(id: &str, defs: &mut Map<String, Value>) {
    if defs.contains_key(id) {
        return;
    }
    let Some(shape) = shapes::shape(id) else {
        return; // `registry::check` already reports the dangling reference.
    };
    defs.insert(id.to_string(), Value::Null);
    let body = shape_body(shape, defs);
    defs.insert(id.to_string(), Value::Object(body));
}
