//! `nodal mcp`: JSON-RPC 2.0 tool server backed by the persistent Actor [`Engine`].

pub mod protocol;
pub mod tools;

use std::io::{BufRead, Write};

use nodal_core::engine::Engine;
use serde_json::{Value, json};

use crate::cli::Cli;
use crate::mcp::protocol::{Answer, Failure, INVALID_PARAMS, METHOD_NOT_FOUND, Message};
use crate::mcp::tools::Fault;

const PROTOCOL: &str = "2025-06-18";
const SERVER: &str = "nodal";

/// Persistent MCP server session lazily owning one [`Engine`] across all JSON-RPC calls.
pub struct Session<'a> {
    cli: &'a Cli,
    engine: Option<Engine>,
}

impl<'a> Session<'a> {
    fn new(cli: &'a Cli) -> Self {
        Self { cli, engine: None }
    }

    pub(crate) fn cli(&self) -> &Cli {
        self.cli
    }

    /// Return the persistent [`Engine`] if a registry already exists on disk (never creating one).
    ///
    /// # Errors
    /// Propagates registry open/migration errors as [`Fault::Refused`].
    pub(crate) fn engine_if_present(&mut self) -> Result<Option<&Engine>, Fault> {
        if self.engine.is_none() {
            let path = self.cli.store_path().map_err(|error| Fault::Refused(error.to_string()))?;
            if !path.exists() {
                return Ok(None);
            }
            self.open_engine(path)?;
        }
        Ok(self.engine.as_ref())
    }

    /// Return the persistent [`Engine`], creating the registry if absent.
    ///
    /// # Errors
    /// Propagates registry open/migration errors as [`Fault::Refused`].
    pub(crate) fn engine(&mut self) -> Result<&Engine, Fault> {
        if self.engine.is_none() {
            let path = self.cli.store_path().map_err(|error| Fault::Refused(error.to_string()))?;
            self.open_engine(path)?;
        }
        self.engine
            .as_ref()
            .ok_or_else(|| Fault::Refused(String::from("engine failed to initialize")))
    }

    fn open_engine(&mut self, path: std::path::PathBuf) -> Result<(), Fault> {
        let engine = Engine::open(path).map_err(|error| Fault::Refused(error.to_string()))?;
        engine
            .store()
            .mutate(Cli::initialize_store)
            .map_err(|error| Fault::Refused(error.to_string()))?;
        self.engine = Some(engine);
        Ok(())
    }

    fn shutdown(&mut self) {
        if let Some(engine) = self.engine.take() {
            engine.shutdown();
        }
    }
}

/// Answer JSON-RPC requests on `input` until EOF, draining the persistent [`Engine`] on exit.
///
/// # Errors
/// [`nodal_core::Error::Io`] when reading stdin or writing stdout fails.
pub fn serve(cli: &Cli, input: &mut dyn BufRead, output: &mut dyn Write) -> nodal_core::Result<()> {
    let mut session = Session::new(cli);
    let mut line = String::new();
    let result = loop {
        line.clear();
        let read = match input.read_line(&mut line) {
            Ok(read) => read,
            Err(error) => break Err(nodal_core::Error::io("<stdin>")(error)),
        };
        if read == 0 {
            break Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some(answer) = answer(&mut session, &line) {
            if let Err(error) = writeln!(output, "{}", answer.line()) {
                break Err(nodal_core::Error::io("<stdout>")(error));
            }
            if let Err(error) = output.flush() {
                break Err(nodal_core::Error::io("<stdout>")(error));
            }
        }
    };
    session.shutdown();
    result
}

fn answer(session: &mut Session<'_>, line: &str) -> Option<Answer> {
    let message = match Message::read(line) {
        Ok(message) => message,
        Err((id, failure)) => return Some(Answer::failed(id, failure)),
    };
    let id = message.id.clone()?;
    Some(match dispatch(session, &message) {
        Ok(result) => Answer::result(id, result),
        Err(failure) => Answer::failed(id, failure),
    })
}

fn dispatch(session: &mut Session<'_>, message: &Message) -> Result<Value, Failure> {
    match message.method.as_str() {
        "initialize" => Ok(initialize()),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(listing()),
        "tools/call" => call(session, &message.params),
        other => {
            Err(Failure::new(METHOD_NOT_FOUND, format!("nodal mcp does not answer {other:?}")))
        }
    }
}

fn initialize() -> Value {
    json!({
        "protocolVersion": PROTOCOL,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
    })
}

/// The tool listing as a document, for the copy `ci/schema-diff.sh` keeps.
#[must_use]
pub fn tool_listing() -> String {
    format!("{:#}\n", listing())
}

fn listing() -> Value {
    let tools: Vec<Value> = tools::all()
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": (tool.schema)(),
            })
        })
        .collect();
    json!({ "tools": tools })
}

fn call(session: &mut Session<'_>, params: &Value) -> Result<Value, Failure> {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(Failure::new(INVALID_PARAMS, "the call names no tool"));
    };
    let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    if let Some((verb, why)) = tools::WITHHELD.iter().find(|(verb, _)| *verb == name) {
        return Ok(refusal(&format!(
            "nodal mcp does not offer {verb}, because {why}; a person runs `nodal {verb}`"
        )));
    }
    let tools = tools::all();
    let Some(tool) = tools.iter().find(|tool| tool.name == name) else {
        return Err(Failure::new(INVALID_PARAMS, format!("nodal mcp has no tool called {name:?}")));
    };
    tools::check(&(tool.schema)(), &arguments)?;
    match (tool.call)(session, &arguments) {
        Ok(answer) => {
            Ok(json!({ "content": [{ "type": "text", "text": answer }], "isError": false }))
        }
        Err(Fault::Refused(why)) => Ok(refusal(&why)),
        Err(Fault::Protocol(failure)) => Err(failure),
    }
}

fn refusal(why: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": why }], "isError": true })
}
