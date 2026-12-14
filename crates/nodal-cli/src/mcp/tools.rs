//! The tools an agent may call, and the ones it may not.

use nodal_core::output::Format;
use serde_json::{Value, json};

use crate::commands::done::Done;
use crate::commands::handoff::Handoff;
use crate::commands::ls::Ls;
use crate::commands::new::New;
use crate::commands::reclaim::Reclaim;
use crate::commands::show::Show;
use crate::mcp::Session;
use crate::mcp::protocol::{Failure, INVALID_PARAMS};

/// One tool, as `tools/list` states it and `tools/call` runs it.
pub struct Tool {
    /// What an agent calls it.
    pub name: &'static str,
    /// What it does, in one sentence.
    pub description: &'static str,
    /// The arguments it takes, as JSON Schema.
    pub schema: fn() -> Value,
    /// The work executed against the persistent MCP [`Session`].
    pub call: fn(&mut Session<'_>, &Value) -> Result<String, Fault>,
}

/// The verbs an agent may not call here, with the reason each one is a person's.
pub const WITHHELD: [(&str, &str); 5] = [
    ("reclaim", "it removes a unit's home"),
    ("merge", "it rewrites a branch and removes the unit"),
    ("gc", "it removes trashed homes and warm bases"),
    ("uninstall", "it removes what Nodal installed on this machine"),
    ("base", "it builds and removes the trees homes are cloned from"),
];

/// Every tool, in the order `tools/list` states them: what reads first, what writes
/// after it.
#[must_use]
pub fn all() -> Vec<Tool> {
    let mut tools = reading();
    tools.extend(writing());
    tools
}

fn reading() -> Vec<Tool> {
    vec![
        Tool {
            name: "ls",
            description: "List every unit of the project: what each one needs next, its \
                          branch, its integration and who is in it.",
            schema: || json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            call: |session, _| match session.engine_if_present()? {
                Some(engine) => render(engine.store().mutate(|store| {
                    Ls { path: None, json: true }.rendered(Some(store), Format::Json)
                })),
                None => render(Ls { path: None, json: true }.rendered(None, Format::Json)),
            },
        },
        Tool {
            name: "show",
            description: "Report one unit in full: its work, its environment, what was \
                          recorded of its home, and its log.",
            schema: || {
                unit_argument("The unit's handle. Defaults to the unit of the working directory.")
            },
            call: |session, arguments| {
                let command = Show { unit: text(arguments, "unit"), json: true };
                let engine = session.engine()?;
                render(engine.store().mutate(move |store| command.rendered(store, Format::Json)))
            },
        },
        Tool {
            name: "check",
            description: "Report what reclaiming a unit would take away, and do none of \
                          it: what is only here, what has another copy, and what is \
                          running.",
            schema: || {
                unit_argument("The unit's handle. Defaults to the unit of the working directory.")
            },
            call: |session, arguments| {
                let command = Reclaim {
                    prune: false,
                    units: text(arguments, "unit").into_iter().collect(),
                    check: true,
                    force: false,
                    json: true,
                    yes: false,
                    take: false,
                };
                let request = command.request(!session.cli().no_hooks);
                let engine = session.engine()?;
                let (answer, _) = engine
                    .store()
                    .mutate(move |store| Reclaim::checked(store, &request, Format::Json))
                    .map_err(|error| refused(&error))?;
                Ok(answer)
            },
        },
    ]
}

fn writing() -> Vec<Tool> {
    vec![
        Tool {
            name: "new",
            description: "Make a unit: a branch, a home cloned from the project, its own \
                          ports and its own environment.",
            schema: new_schema,
            call: |session, arguments| {
                let hooks = !session.cli().no_hooks;
                let command = New {
                    path: None,
                    objective: Some(required(arguments, "objective")?),
                    name: text(arguments, "name"),
                    from: text(arguments, "from"),
                    carry: flag(arguments, "carry"),
                    json: true,
                };
                let engine = session.engine()?;
                let (answer, _) = engine
                    .store()
                    .mutate(move |store| command.made(store, hooks, Format::Json))
                    .map_err(|error| refused(&error))?;
                Ok(answer)
            },
        },
        Tool {
            name: "handoff",
            description: "Leave a note on a unit for whoever continues it, which the \
                          unit's memory carries to the next session.",
            schema: handoff_schema,
            call: |session, arguments| {
                let command = Handoff {
                    unit: text(arguments, "unit"),
                    text: required(arguments, "text")?,
                    json: true,
                };
                let engine = session.engine()?;
                render(engine.store().mutate(move |store| command.rendered(store, Format::Json)))
            },
        },
        Tool {
            name: "done",
            description: "Push a unit's work for review and report where the change is \
                          opened. It sends the unit's branch and nothing else.",
            schema: done_schema,
            call: |session, arguments| {
                let command = Done {
                    unit: text(arguments, "unit"),
                    remote: text(arguments, "remote"),
                    wip: false,
                    json: true,
                };
                let engine = session.engine()?;
                render(engine.store().mutate(move |store| command.rendered(store, Format::Json)))
            },
        },
    ]
}

fn unit_argument(about: &str) -> Value {
    json!({
        "type": "object",
        "properties": { "unit": { "type": "string", "description": about } },
        "additionalProperties": false,
    })
}

fn new_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "objective": { "type": "string", "description": "What the unit is for." },
            "name": { "type": "string", "description": "The handle to give it. Derived from the objective when it is not said." },
            "from": { "type": "string", "description": "The branch to fork from. The project's own default when it is not said." },
            "carry": { "type": "boolean", "description": "Copy the checkout's uncommitted work into the new home." },
        },
        "required": ["objective"],
        "additionalProperties": false,
    })
}

fn handoff_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "unit": { "type": "string", "description": "The unit's handle. Defaults to the unit of the working directory." },
            "text": { "type": "string", "description": "What to leave for whoever continues the unit." },
        },
        "required": ["text"],
        "additionalProperties": false,
    })
}

fn done_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "unit": { "type": "string", "description": "The unit's handle. Defaults to the unit of the working directory." },
            "remote": { "type": "string", "description": "The remote to push to. `origin` when it is not said." },
        },
        "additionalProperties": false,
    })
}

/// Why a call produced no answer.
#[derive(Debug)]
pub enum Fault {
    /// The message was wrong.
    Protocol(Failure),
    /// The work said no, in the words a person would be told.
    Refused(String),
}

/// Check one call's arguments against the tool's own published schema.
///
/// # Errors
/// [`INVALID_PARAMS`] naming the key at fault.
pub fn check(schema: &Value, arguments: &Value) -> Result<(), Failure> {
    let Some(given) = arguments.as_object() else {
        return Err(Failure::new(INVALID_PARAMS, "arguments must be an object"));
    };
    let properties = schema.get("properties").and_then(Value::as_object);
    for key in given.keys() {
        if !properties.is_some_and(|declared| declared.contains_key(key)) {
            return Err(Failure::new(
                INVALID_PARAMS,
                format!("this tool takes no argument called {key:?}"),
            ));
        }
    }
    for (key, declared) in properties.into_iter().flatten() {
        let wanted = declared.get("type").and_then(Value::as_str).unwrap_or("string");
        match given.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(_)) if wanted == "string" => {}
            Some(Value::Bool(_)) if wanted == "boolean" => {}
            Some(held) => {
                return Err(Failure::new(
                    INVALID_PARAMS,
                    format!("{key} must be a {wanted}; it is {held}"),
                ));
            }
        }
    }
    for key in schema.get("required").and_then(Value::as_array).into_iter().flatten() {
        let Some(key) = key.as_str() else { continue };
        if !given.contains_key(key) || given[key].is_null() {
            return Err(Failure::new(INVALID_PARAMS, format!("{key} is required")));
        }
    }
    Ok(())
}

fn text(arguments: &Value, name: &str) -> Option<String> {
    arguments.get(name).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn required(arguments: &Value, name: &str) -> Result<String, Fault> {
    text(arguments, name)
        .ok_or_else(|| Fault::Protocol(Failure::new(INVALID_PARAMS, format!("{name} is required"))))
}

fn flag(arguments: &Value, name: &str) -> bool {
    arguments.get(name).and_then(Value::as_bool).unwrap_or(false)
}

fn render(answer: nodal_core::Result<String>) -> Result<String, Fault> {
    answer.map_err(|error| refused(&error))
}

fn refused(error: &nodal_core::Error) -> Fault {
    Fault::Refused(error.to_string())
}
