//! `.claude/settings.json`: putting Nodal's hooks in it, and taking exactly them out.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::{Error, Result};

/// The directory the settings file is in, relative to a project root.
pub const DIR: &str = ".claude";

/// The settings file itself, relative to a project root.
pub const FILE: &str = ".claude/settings.json";

/// The settings file's own name, inside whichever directory holds it.
pub const NAME: &str = "settings.json";

/// The variable Claude Code reads to move its configuration directory.
pub const CONFIG_DIR_VAR: &str = "CLAUDE_CONFIG_DIR";

/// The token every command Nodal writes into the file carries.
pub const MARKER: &str = "nodal claude-code";

const HOOKS: &str = "hooks";

const COMMAND: &str = "command";

const STEP: &str = "  ";

const ONE_LEVEL: &str = "  ";

const TWO_LEVELS: &str = "    ";

/// One hook Nodal installs: the event it answers, and what runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    /// The event name Claude Code fires, spelled as Claude Code spells it.
    pub event: &'static str,
    /// The shell command, carrying [`MARKER`].
    pub command: String,
    /// How long the command may take, in seconds, when it is worth saying.
    pub timeout: Option<u32>,
}

/// Where the settings file of the project at `root` is.
#[must_use]
pub fn path(root: &Path) -> PathBuf {
    root.join(FILE)
}

/// Where the person's own settings file is, the one Claude Code reads in every project.
#[must_use]
pub fn user_path(home: &Path) -> PathBuf {
    match std::env::var_os(CONFIG_DIR_VAR).filter(|value| !value.is_empty()) {
        Some(moved) => PathBuf::from(moved).join(NAME),
        None => home.join(FILE),
    }
}

/// Which settings file a set of hooks goes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// The person's own settings file. What `--claude-hooks` writes.
    #[default]
    User,
    /// The project's settings file. What `--claude-hooks=project` writes.
    Project,
}

impl Scope {
    /// The word a person types for this scope, and reads in a report.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

/// `text` with `hooks` installed, or `None` when it already reads exactly that way.
///
/// # Errors
/// [`Error::InvalidValue`] when the file is not a JSON object.
pub fn add(text: &str, hooks: &[Hook]) -> Result<Option<String>> {
    let base = match remove(text, hooks) {
        Some(stripped) => stripped,
        None => text.to_owned(),
    };
    written(text, &base, HOOKS, &members(hooks))
}

fn written(text: &str, base: &str, container: &str, members: &[String]) -> Result<Option<String>> {
    let document = parse(base)?;
    let installed = splice(base, &document, container, members);
    Ok((installed != text).then_some(installed))
}

/// `text` with everything Nodal added taken out, or `None` when it added nothing.
#[must_use]
pub fn remove(text: &str, hooks: &[Hook]) -> Option<String> {
    if let Some(exact) = cut(text, HOOKS, &members(hooks)) {
        return Some(exact);
    }
    if !holds_hooks(text) {
        return None;
    }
    let mut document = parse(text).ok()?;
    strip(&mut document);
    Some(render(&document))
}

/// Whether a document holds nothing at all.
#[must_use]
pub fn is_empty(text: &str) -> bool {
    parse(text).is_ok_and(|document| document.is_empty())
}

/// Whether `text` holds a hook Nodal wrote.
#[must_use]
pub fn holds_hooks(text: &str) -> bool {
    parse(text).is_ok_and(|document| holds_marker(&document))
}

/// Every event of `text` that Claude Code would fire at something other than Nodal.
#[must_use]
pub fn other_events(text: &str) -> Vec<String> {
    let Ok(document) = parse(text) else { return Vec::new() };
    let Some(events) = document.get(HOOKS).and_then(Value::as_object) else { return Vec::new() };
    events.iter().filter(|(_, groups)| !all_nodal(groups)).map(|(event, _)| event.clone()).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ends {
    /// The object already had members.
    Comma,
    /// The object was empty.
    Newline,
}

impl Ends {
    const fn text(self) -> &'static str {
        match self {
            Self::Comma => ",",
            Self::Newline => "\n",
        }
    }

    const fn of(count: usize) -> Self {
        if count == 0 { Self::Newline } else { Self::Comma }
    }
}

fn splice(
    text: &str,
    document: &Map<String, Value>,
    container: &str,
    members: &[String],
) -> String {
    let (before, after) = if text.trim().is_empty() { ("{", "}\n") } else { (text, "") };
    let (at, region) = if let Some(at) = opening(before, container) {
        let count = document.get(container).and_then(Value::as_object).map_or(0, Map::len);
        (at, inside(members, &indent_at(before, at, TWO_LEVELS), Ends::of(count)))
    } else {
        let at = opening_brace(before).unwrap_or(before.len());
        let indent = indent_at(before, at, ONE_LEVEL);
        (at, object(container, members, &indent, Ends::of(document.len())))
    };
    format!("{}{region}{}{after}", &before[..at], &before[at..])
}

fn cut(text: &str, container: &str, members: &[String]) -> Option<String> {
    let region = candidates(text, container, members)
        .into_iter()
        .find(|region| text.contains(region.as_str()))?;
    Some(text.replacen(&region, "", 1))
}

fn candidates(text: &str, container: &str, members: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    if let Some(at) = opening_brace(text) {
        let indent = indent_at(text, at, ONE_LEVEL);
        found.push(object(container, members, &indent, Ends::Comma));
        found.push(object(container, members, &indent, Ends::Newline));
    }
    if let Some(at) = opening(text, container) {
        let indent = indent_at(text, at, TWO_LEVELS);
        found.push(inside(members, &indent, Ends::Comma));
        found.push(inside(members, &indent, Ends::Newline));
    }
    found
}

fn inside(members: &[String], indent: &str, ends: Ends) -> String {
    let written: Vec<String> =
        members.iter().map(|member| format!("{indent}{}", reindent(member, indent))).collect();
    format!("\n{}{}", written.join(",\n"), ends.text())
}

fn object(container: &str, members: &[String], indent: &str, ends: Ends) -> String {
    let inner = format!("{indent}{STEP}");
    let written: Vec<String> =
        members.iter().map(|member| format!("{inner}{}", reindent(member, &inner))).collect();
    format!("\n{indent}\"{container}\": {{\n{}\n{indent}}}{}", written.join(",\n"), ends.text())
}

fn member(hook: &Hook) -> String {
    let groups = Value::Array(vec![group(hook)]);
    format!("\"{}\": {}", hook.event, pretty(&groups))
}

fn named(name: &str, value: &Value) -> String {
    format!("\"{name}\": {}", pretty(value))
}

fn members(hooks: &[Hook]) -> Vec<String> {
    hooks.iter().map(member).collect()
}

/// `text` with one named member of one named object spliced in, or `None` when it
/// already reads that way.
///
/// # Errors
/// [`Error::InvalidValue`] when the file is not a JSON object.
pub fn add_member(
    text: &str,
    container: &str,
    name: &str,
    value: &Value,
) -> Result<Option<String>> {
    let members = vec![named(name, value)];
    let base = match remove_member(text, container, name, value) {
        Some(stripped) => stripped,
        None => text.to_owned(),
    };
    written(text, &base, container, &members)
}

/// `text` with that member taken out, or `None` when it is not there as Nodal wrote it.
#[must_use]
pub fn remove_member(text: &str, container: &str, name: &str, value: &Value) -> Option<String> {
    if let Some(exact) = cut(text, container, &[named(name, value)]) {
        return Some(exact);
    }
    let mut document = parse(text).ok()?;
    let held = document.get_mut(container)?.as_object_mut()?;
    held.remove(name)?;
    if held.is_empty() {
        document.remove(container);
    }
    Some(render(&document))
}

/// Whether `text` holds that member exactly as [`add_member`] writes it.
#[must_use]
pub fn holds_member(text: &str, container: &str, name: &str, value: &Value) -> bool {
    remove_member(text, container, name, value).is_some()
}

fn group(hook: &Hook) -> Value {
    let mut entry = Map::new();
    entry.insert(String::from("type"), Value::String(String::from(COMMAND)));
    entry.insert(String::from(COMMAND), Value::String(hook.command.clone()));
    if let Some(seconds) = hook.timeout {
        entry.insert(String::from("timeout"), Value::from(seconds));
    }
    let mut group = Map::new();
    group.insert(String::from(HOOKS), Value::Array(vec![Value::Object(entry)]));
    Value::Object(group)
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| String::from("[]"))
}

fn reindent(text: &str, indent: &str) -> String {
    text.replace('\n', &format!("\n{indent}"))
}

fn render(document: &Map<String, Value>) -> String {
    serde_json::to_string_pretty(document)
        .map_or_else(|_| String::from("{}"), |text| format!("{text}\n"))
}

/// Whether this text is a file this module could write into.
///
/// # Errors
/// [`Error::InvalidValue`] when the text is not a JSON object.
pub fn parsed(text: &str) -> Result<()> {
    parse(text).map(drop)
}

fn parse(text: &str) -> Result<Map<String, Value>> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(not_an_object(String::from("it holds something other than an object"))),
        Err(error) => Err(not_an_object(error.to_string())),
    }
}

fn not_an_object(why: String) -> Error {
    Error::InvalidValue { kind: "claude code settings", value: why }
}

fn opening_brace(text: &str) -> Option<usize> {
    text.find('{').map(|at| at + 1)
}

fn opening(text: &str, key: &str) -> Option<usize> {
    let quoted = format!("\"{key}\"");
    let mut scan = Scan::default();
    let mut wanted = false;
    for (at, character) in text.char_indices() {
        if scan.in_string(character) {
            continue;
        }
        match character {
            '{' if wanted && scan.depth == 1 => return Some(at + 1),
            '{' | '[' => scan.depth += 1,
            '}' | ']' => scan.depth -= 1,
            ',' => wanted = false,
            ':' if scan.depth == 1 => wanted = text[..at].trim_end().ends_with(&quoted),
            _ => {}
        }
    }
    None
}

#[derive(Debug, Default)]
struct Scan {
    /// How many objects and arrays are open.
    depth: i32,
    /// Whether the scan is inside a string literal.
    string: bool,
    /// Whether the last character inside a string was a backslash.
    escaped: bool,
}

impl Scan {
    fn in_string(&mut self, character: char) -> bool {
        if self.string {
            self.escaped = !self.escaped && character == '\\';
            self.string = self.escaped || character != '"';
            return true;
        }
        if character == '"' {
            self.string = true;
            self.escaped = false;
            return true;
        }
        false
    }
}

fn indent_at(text: &str, at: usize, fallback: &str) -> String {
    let rest = text.get(at..).unwrap_or_default();
    let Some(line) = rest.split('\n').nth(1) else { return String::from(fallback) };
    let indent: String = line.chars().take_while(|character| *character == ' ').collect();
    if indent.is_empty() { String::from(fallback) } else { indent }
}

fn strip(document: &mut Map<String, Value>) {
    let Some(Value::Object(events)) = document.get_mut(HOOKS) else { return };
    for groups in events.values_mut() {
        let Some(list) = groups.as_array_mut() else { continue };
        for group in list.iter_mut() {
            if let Some(inner) = group.get_mut(HOOKS).and_then(Value::as_array_mut) {
                inner.retain(|hook| !is_nodal(hook));
            }
        }
        list.retain(|group| !is_empty_group(group));
    }
    events.retain(|_, groups| !groups.as_array().is_some_and(Vec::is_empty));
    if events.is_empty() {
        document.remove(HOOKS);
    }
}

fn is_empty_group(group: &Value) -> bool {
    group.get(HOOKS).and_then(Value::as_array).is_some_and(Vec::is_empty)
}

fn is_nodal(hook: &Value) -> bool {
    hook.get(COMMAND).and_then(Value::as_str).is_some_and(|command| command.contains(MARKER))
}

fn all_nodal(groups: &Value) -> bool {
    inner_hooks(groups).all(is_nodal)
}

fn holds_marker(document: &Map<String, Value>) -> bool {
    document
        .get(HOOKS)
        .and_then(Value::as_object)
        .is_some_and(|events| events.values().any(|groups| inner_hooks(groups).any(is_nodal)))
}

fn inner_hooks(groups: &Value) -> impl Iterator<Item = &Value> {
    groups
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| group.get(HOOKS).and_then(Value::as_array))
        .flatten()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail by panicking")]

    use super::{Hook, MARKER, add, holds_hooks, is_empty, other_events, remove};

    fn hooks() -> Vec<Hook> {
        vec![
            Hook {
                event: "WorktreeCreate",
                command: String::from("exec nodal claude-code worktree-create"),
                timeout: Some(900),
            },
            Hook {
                event: "SessionStart",
                command: String::from("exec nodal claude-code session-start"),
                timeout: None,
            },
        ]
    }

    fn round_trip(before: &str) -> String {
        let installed = add(before, &hooks()).unwrap().expect("the install did nothing");
        assert!(holds_hooks(&installed), "{installed}");
        assert!(
            serde_json::from_str::<serde_json::Value>(&installed).is_ok(),
            "the install wrote something that is not JSON: {installed}"
        );
        remove(&installed, &hooks()).expect("the removal found nothing")
    }

    #[test]
    fn a_settings_file_is_byte_identical_after_an_install_and_an_uninstall() {
        for before in [
            "{}",
            "{}\n",
            "{\n  \"permissions\": {\n    \"allow\": []\n  }\n}\n",
            "{\n  \"hooks\": {}\n}\n",
            "{\"permissions\":{\"allow\":[]}}",
            "{\n    \"env\": {\n        \"TZ\": \"UTC\"\n    }\n}\n",
        ] {
            assert_eq!(round_trip(before), before, "{before:?} did not survive the round trip");
        }
    }

    #[test]
    fn a_project_with_no_settings_file_is_left_with_no_settings_file() {
        let installed = add("", &hooks()).unwrap().unwrap();
        assert!(installed.starts_with("{\n"), "{installed}");
        let removed = remove(&installed, &hooks()).unwrap();
        assert!(is_empty(&removed), "the file was left holding something: {removed:?}");
    }

    #[test]
    fn a_hook_somebody_else_installed_survives_both_halves() {
        let theirs = "{\n  \"hooks\": {\n    \"SessionStart\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"./scripts/greet.sh\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
        let installed = add(theirs, &hooks()).unwrap().unwrap();
        assert!(installed.contains("./scripts/greet.sh"), "{installed}");
        assert!(installed.contains(MARKER), "{installed}");
        assert_eq!(round_trip(theirs), theirs, "somebody else's hook was not put back");
    }

    #[test]
    fn installing_twice_is_installing_once() {
        let installed = add("{}\n", &hooks()).unwrap().unwrap();
        assert!(add(&installed, &hooks()).unwrap().is_none(), "a second install wrote again");
    }

    #[test]
    fn a_command_that_has_changed_replaces_the_one_that_is_there() {
        let installed = add("{}\n", &hooks()).unwrap().unwrap();
        let mut later = hooks();
        later[0].command = String::from("exec nodal claude-code worktree-create --new-flag");
        let again = add(&installed, &later).unwrap().expect("the changed command was not written");
        assert!(again.contains("--new-flag"), "{again}");
        assert_eq!(
            again.matches("worktree-create").count(),
            1,
            "the changed command joined the one it should have replaced: {again}"
        );
    }

    #[test]
    fn a_file_that_holds_no_hook_of_ours_is_left_alone() {
        assert!(remove("{\n  \"permissions\": {}\n}\n", &hooks()).is_none());
        assert!(!holds_hooks("{\n  \"permissions\": {}\n}\n"));
    }

    #[test]
    fn a_file_that_was_reformatted_since_the_install_still_loses_the_hooks() {
        let installed = add("{}\n", &hooks()).unwrap().unwrap();
        let value: serde_json::Value = serde_json::from_str(&installed).unwrap();
        let reformatted = serde_json::to_string(&value).unwrap();
        let removed = remove(&reformatted, &hooks()).expect("the fallback found nothing");
        assert!(!holds_hooks(&removed), "{removed}");
        assert!(is_empty(&removed), "{removed}");
    }

    #[test]
    fn what_stays_in_the_file_is_named_before_it_is_edited() {
        let theirs = "{\n  \"hooks\": {\n    \"PreToolUse\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"./scripts/audit.sh\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
        let installed = add(theirs, &hooks()).unwrap().unwrap();
        assert_eq!(other_events(&installed), vec![String::from("PreToolUse")]);
    }

    #[test]
    fn a_file_that_is_not_an_object_is_refused_rather_than_rewritten() {
        assert!(add("[1, 2]", &hooks()).is_err());
        assert!(add("not json at all", &hooks()).is_err());
    }

    #[test]
    fn a_brace_inside_somebody_command_text_is_not_read_as_structure() {
        let theirs = "{\n  \"env\": {\n    \"NOTE\": \"a \\\"hooks\\\": { in a string\"\n  }\n}\n";
        assert_eq!(round_trip(theirs), theirs);
    }
}
