//! The recipe: read `nodal.toml`, infer what it does not say, and name what is left.

mod codec;
pub mod infer;

pub use crate::recipe::codec::{change, gap, merge, parse, render};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::model::recipe::Recipe;
use crate::recipe::change::Change;
use crate::recipe::gap::Gap;
use crate::recipe::infer::{Confidence, Project};
use crate::recipe::merge::Merge;

/// The file a project's recipe lives in, at the project root.
pub const FILE_NAME: &str = "nodal.toml";

/// A project's recipe as it actually applies: the file over the inference, with
/// whatever neither of them answered still named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    /// The merged recipe.
    pub recipe: Recipe,
    /// What no source could answer, in a stable order.
    pub gaps: Vec<Gap>,
    /// How sure inference was, by key path. A key the file states is not listed: it is
    /// not a guess.
    pub confidence: BTreeMap<String, Confidence>,
    /// The text of the project's own `nodal.toml`, `None` when it has none.
    pub file: Option<String>,
}

/// Read `root`'s recipe: its file if it has one, over what its files imply.
///
/// # Errors
/// [`Error::Io`] if `nodal.toml` exists but cannot be read, and [`Error::Recipe`] if it
/// is not a recipe.
pub fn load(root: impl AsRef<Path>) -> Result<Effective> {
    loaded(root.as_ref()).map(|(effective, _)| effective)
}

fn loaded(root: &Path) -> Result<(Effective, Project)> {
    let path = root.join(FILE_NAME);
    let (explicit, file) = match std::fs::read_to_string(&path) {
        Ok(text) => (parse::parse(&text, &path)?, Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Recipe::default(), None),
        Err(error) => return Err(Error::io(&path)(error)),
    };

    let project = Project::open(root);
    let proposed = infer::infer(&project);
    let recipe = explicit.merge(proposed.recipe);
    let gaps = proposed.gaps.into_iter().filter(|gap| !gap.key.is_answered_by(&recipe)).collect();
    Ok((Effective { recipe, gaps, confidence: proposed.confidence, file }, project))
}

/// What `nodal init` would write, and what it would leave for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitPlan {
    /// The file that would be written.
    pub path: PathBuf,
    /// Its exact contents.
    pub contents: String,
    /// The questions the file will carry.
    pub gaps: Vec<Gap>,
    /// The text of the recipe that is there now, `None` when the project has none. Its
    /// keys are in `contents`: init proposes around what a person wrote, it never drops
    /// them. Its comments are not, which is what [`InitPlan::changes`] reports.
    pub existing: Option<String>,
    /// The lifecycle hooks the effective recipe declares. `nodal init` approves them as
    /// a set when it writes the file, and they are here so that it does not have to
    /// read the recipe a second time to know what it is approving.
    pub hooks: crate::model::Hooks,
    /// Where the lockfile of the inferred manager disagrees with its manifest, so that
    /// `nodal init` can say so before the first `nodal new` installs from it.
    pub disagreement: Option<String>,
}

/// Work out what `nodal init` should write for the project at `root`. Reads only.
///
/// # Errors
/// Whatever [`load`] returns.
pub fn plan_init(root: impl AsRef<Path>) -> Result<InitPlan> {
    let root = root.as_ref();
    let (effective, project) = loaded(root)?;
    let disagreement = infer::package_manager::disagreement(&project, &effective.recipe);
    Ok(InitPlan {
        path: root.join(FILE_NAME),
        contents: render::render(&effective.recipe, &effective.gaps),
        gaps: effective.gaps,
        existing: effective.file,
        hooks: effective.recipe.hooks,
        disagreement,
    })
}

impl InitPlan {
    /// Which lines writing this plan would change in the file that is there now.
    #[must_use]
    pub fn changes(&self) -> Vec<Change> {
        change::lines(self.existing.as_deref().unwrap_or_default(), &self.contents)
    }

    /// Whether a recipe is already there.
    #[must_use]
    pub const fn existed(&self) -> bool {
        self.existing.is_some()
    }
}

/// Write the planned file. Idempotent: writing the same plan twice leaves the same
/// bytes, and an existing recipe is only overwritten when `overwrite` says so.
///
/// # Errors
/// [`Error::RecipeExists`] when a recipe is already there and `overwrite` is false, and
/// [`Error::Io`] if the file cannot be written.
pub fn apply_init(plan: &InitPlan, overwrite: bool) -> Result<()> {
    use std::io::Write as _;

    if overwrite {
        return std::fs::write(&plan.path, &plan.contents).map_err(Error::io(&plan.path));
    }
    let mut file = match std::fs::File::create_new(&plan.path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(Error::RecipeExists { path: plan.path.clone() });
        }
        Err(error) => return Err(Error::io(&plan.path)(error)),
    };
    file.write_all(plan.contents.as_bytes()).map_err(Error::io(&plan.path))
}
