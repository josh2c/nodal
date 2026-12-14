//! Output layer: one value rendered as aligned human text or JSON.

pub mod human;
pub mod view;

use std::io::Write;

use serde::Serialize;

pub use crate::output::human::{Block, Doc, Field, Table};
pub use crate::output::notice::Notice;

/// JSON serialization for [`Render`] values.
pub mod json {
    use crate::output::Render;

    /// Pretty-printed JSON with a trailing newline.
    ///
    /// # Errors
    /// [`crate::Error::Render`] if serialization fails.
    pub fn pretty<T: Render>(value: &T) -> crate::Result<String> {
        let mut text = serde_json::to_string_pretty(value)
            .map_err(|source| crate::Error::Render { kind: T::KIND, source })?;
        text.push('\n');
        Ok(text)
    }
}

/// Recurring notices collapsed to one line per distinct cause.
pub mod notice {
    const NAMED: usize = 2;

    /// One non-fatal operational notice.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Notice {
        /// Optional named subject (e.g. unit slug).
        pub subject: Option<String>,
        /// Stable cause description used for deduplication.
        pub cause: String,
    }

    impl Notice {
        /// Create a notice about a specific subject.
        pub fn about(subject: impl Into<String>, cause: impl Into<String>) -> Self {
            Self { subject: Some(subject.into()), cause: cause.into() }
        }

        /// Create a run-wide notice.
        pub fn general(cause: impl Into<String>) -> Self {
            Self { subject: None, cause: cause.into() }
        }
    }

    /// Collapse notices by distinct cause in first-seen order.
    #[must_use]
    pub fn collapse(notices: &[Notice], plural: &str) -> Vec<String> {
        let mut causes: Vec<(&str, Vec<&str>)> = Vec::new();
        for notice in notices {
            let at =
                causes.iter().position(|(cause, _)| *cause == notice.cause).unwrap_or_else(|| {
                    causes.push((&notice.cause, Vec::new()));
                    causes.len() - 1
                });
            if let Some(subject) = notice.subject.as_deref()
                && !causes[at].1.contains(&subject)
            {
                causes[at].1.push(subject);
            }
        }
        causes.into_iter().map(|(cause, subjects)| line(cause, &subjects, plural)).collect()
    }

    fn line(cause: &str, subjects: &[&str], plural: &str) -> String {
        match subjects.len() {
            0 => cause.to_owned(),
            count if count <= NAMED => format!("{}: {cause}", subjects.join(", ")),
            count => format!("{count} {plural}: {cause}"),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{Notice, collapse};

        const TRACKED: &str = "the project tracks CLAUDE.md, so nodal did not write in it";

        fn tracked(units: &[&str]) -> Vec<Notice> {
            units.iter().map(|unit| Notice::about(*unit, TRACKED)).collect()
        }

        #[test]
        fn collapse_deduplicates_and_preserves_order() {
            assert_eq!(
                collapse(&tracked(&["auth", "export", "import"]), "units"),
                vec![format!("3 units: {TRACKED}")]
            );
            assert_eq!(
                collapse(&tracked(&["auth", "export"]), "units"),
                vec![format!("auth, export: {TRACKED}")]
            );
            assert_eq!(collapse(&tracked(&["auth"]), "units"), vec![format!("auth: {TRACKED}")]);
            assert_eq!(
                collapse(&[Notice::general("git unavailable")], "units"),
                vec![String::from("git unavailable")]
            );
            assert_eq!(
                collapse(
                    &[Notice::about("auth", TRACKED), Notice::about("auth", TRACKED)],
                    "units"
                ),
                vec![format!("auth: {TRACKED}")]
            );
            assert_eq!(
                collapse(
                    &[
                        Notice::about("auth", "second cause"),
                        Notice::about("export", "first cause"),
                        Notice::about("import", "second cause"),
                    ],
                    "units"
                ),
                vec![
                    String::from("auth, import: second cause"),
                    String::from("export: first cause"),
                ]
            );
            assert_eq!(collapse(&[], "units"), [] as [String; 0]);
        }
    }
}

/// Output format requested by a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// Aligned human-readable text.
    #[default]
    Human,
    /// Pretty JSON for tools.
    Json,
}

impl Format {
    /// Select [`Format::Json`] when `json` is true, else [`Format::Human`].
    #[must_use]
    pub const fn from_json_flag(json: bool) -> Self {
        if json { Self::Json } else { Self::Human }
    }
}

/// A read-command value renderable as both human text and JSON.
pub trait Render: Serialize {
    /// Type name used in render error messages.
    const KIND: &'static str;

    /// Build the human-readable document layout.
    fn doc(&self) -> Doc;
}

/// Render `value` in `format`, ending with a single newline.
///
/// # Errors
/// [`crate::Error::Render`] if JSON encoding fails.
pub fn render<T: Render>(value: &T, format: Format) -> crate::Result<String> {
    match format {
        Format::Human => Ok(value.doc().to_string()),
        Format::Json => json::pretty(value),
    }
}

/// Render `value` and write it to `out`.
///
/// # Errors
/// [`crate::Error::Render`] or [`crate::Error::Io`].
pub fn write<T: Render, W: Write>(value: &T, format: Format, out: &mut W) -> crate::Result<()> {
    let text = render(value, format)?;
    out.write_all(text.as_bytes()).map_err(crate::Error::io(T::KIND))
}
