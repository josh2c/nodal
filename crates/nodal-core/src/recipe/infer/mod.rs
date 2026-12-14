//! Inference: read what a project already says about itself and propose a recipe.

mod sources;

pub use crate::recipe::infer::sources::{
    backend, cargo, env_names, layout, migrations, package_manager, python, scripts, services,
    source, toolchain,
};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::model::recipe::Recipe;
use crate::recipe::gap::Gap;
use crate::recipe::merge::Merge;

pub use crate::recipe::infer::source::Project;

/// How much a proposed key can be relied on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    /// Follows from a convention rather than from the project's own files.
    Medium,
    /// Stated by a file in the project.
    High,
}

/// What one source, or the whole engine, has to propose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    /// The keys this source could fill in.
    pub recipe: Recipe,
    /// How sure it is, by `nodal.toml` key path.
    pub confidence: BTreeMap<String, Confidence>,
    /// What it could not answer.
    pub gaps: Vec<Gap>,
}

impl Proposal {
    /// Record a confidence for one key path.
    #[must_use]
    pub fn sure(mut self, key: &str, confidence: Confidence) -> Self {
        self.confidence.insert(key.to_owned(), confidence);
        self
    }

    /// Record a gap.
    #[must_use]
    pub fn gap(mut self, gap: Gap) -> Self {
        self.gaps.push(gap);
        self
    }

    fn absorb(&mut self, later: Self) {
        let earlier = std::mem::take(&mut self.recipe);
        self.recipe = earlier.merge(later.recipe);
        for (key, confidence) in later.confidence {
            self.confidence.entry(key).or_insert(confidence);
        }
        self.gaps.extend(later.gaps);
    }
}

type Source = (&'static str, fn(&Project, &Recipe) -> Proposal);

const SOURCES: &[Source] = &[
    ("package manager", package_manager::infer),
    ("toolchain", toolchain::infer),
    ("scripts", scripts::infer),
    ("cargo", cargo::infer),
    ("python", python::infer),
    ("layout", layout::infer),
    ("migrations", migrations::infer),
    ("services", services::infer),
    ("backend", backend::infer),
    ("environment names", env_names::infer),
];

/// Run every source over `project` and return the recipe they propose together.
#[must_use]
pub fn infer(project: &Project) -> Proposal {
    let mut proposal = Proposal::default();
    for (name, source) in SOURCES {
        let found = source(project, &proposal.recipe);
        tracing::debug!(source = name, gaps = found.gaps.len(), "recipe inference: source ran");
        proposal.absorb(found);
    }
    package_manager::lead(&mut proposal.recipe);
    proposal.gaps.sort_by_key(|gap| gap.key);
    proposal.gaps.dedup_by_key(|gap| gap.key);
    proposal
}
