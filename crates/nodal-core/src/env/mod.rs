//! Activation: the environment a unit's home carries, and the files that deliver it.

pub mod files;
mod parts;

pub use crate::env::parts::{secrets, stand_in, vars};

use std::collections::BTreeMap;
use std::path::Path;

use crate::Result;
use crate::model::manifest::{Manifest, Missing, Origin, Want};
use crate::model::{EnvName, Environment, Project, Recipe, Timestamp, Unit, Version};
use crate::workspace::home;

pub use crate::env::secrets::MachineSecrets;
pub use crate::env::stand_in::StandIns;

/// One variable of an activated home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvVar {
    /// The name, as it appears left of `=`.
    name: EnvName,
    /// Who supplied the value.
    origin: Origin,
    /// The value. Never rendered; see [`EnvVar::expose`].
    value: secrets::Value,
}

impl EnvVar {
    /// A variable with a value from `origin`.
    #[must_use]
    pub fn new(name: EnvName, origin: Origin, value: secrets::Value) -> Self {
        Self { name, origin, value }
    }

    /// The name.
    #[must_use]
    pub fn name(&self) -> &EnvName {
        &self.name
    }

    /// Who supplied it.
    #[must_use]
    pub const fn origin(&self) -> Origin {
        self.origin
    }

    /// The value, for the two writers that have to have it: the dotenv file and the
    /// export rendering. Nothing else calls this.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.value.expose()
    }
}

/// What a unit's home is activated with: the variables, and the names nothing answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activation {
    /// Every variable, in the order a file lists them: identity first, then the
    /// declared names in the recipe's order.
    pub vars: Vec<EnvVar>,
    /// Every declared name no source answered.
    pub missing: Vec<Missing>,
}

impl Activation {
    /// Every name that holds a stand-in rather than a produced value, in file order.
    #[must_use]
    pub fn stand_ins(&self) -> Vec<EnvName> {
        self.vars
            .iter()
            .filter(|var| var.origin == Origin::StandIn)
            .map(|var| var.name.clone())
            .collect()
    }

    /// The variable with this name, if the home has one.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&EnvVar> {
        self.vars.iter().find(|var| var.name.as_str() == name)
    }

    /// The names and origins, which is what the manifest keeps.
    #[must_use]
    pub fn origins(&self) -> BTreeMap<EnvName, Origin> {
        self.vars.iter().map(|var| (var.name.clone(), var.origin)).collect()
    }

    /// The manifest for this activation: identity, names, origins, and what is missing.
    #[must_use]
    pub fn manifest(&self, unit: &Unit, environment: &Environment, project: &Project) -> Manifest {
        Manifest {
            unit: unit.id,
            environment: environment.id,
            slug: unit.slug.clone(),
            project: project.name.clone(),
            host: environment.host.clone(),
            home: environment.home.clone(),
            written_at: Timestamp::now(),
            binary_version: Version::of_this_binary(),
            env: self.origins(),
            missing: self.missing.clone(),
        }
    }
}

/// What activation is assembled from, besides the recipe and the registry rows.
#[derive(Debug, Clone, Default)]
pub struct Produced(BTreeMap<EnvName, String>);

impl Produced {
    /// The values a set of adapters produced.
    #[must_use]
    pub fn new(values: BTreeMap<EnvName, String>) -> Self {
        Self(values)
    }

    /// Whether nothing was produced.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Assemble the environment for one materialisation.
///
/// # Errors
/// [`crate::Error::InvalidValue`] if a `NODAL_*` constant is invalid or stand-in derivation fails.
pub fn resolve(
    subject: (&Unit, &Environment, &Project),
    recipe: &Recipe,
    produced: &Produced,
    stand_ins: Option<&StandIns>,
    secrets: &MachineSecrets,
) -> Result<Activation> {
    let (unit, environment, project) = subject;
    let mut vars: Vec<EnvVar> = vars::identity(unit, environment, project)?
        .into_iter()
        .map(|(name, value)| EnvVar::new(name, vars::ORIGIN, secrets::Value::new(value)))
        .collect();
    let mut missing = Vec::new();

    for name in &recipe.env.generated {
        if let Some(value) = produced.0.get(name) {
            vars.push(EnvVar::new(name.clone(), Origin::Generated, secrets::Value::new(value)));
            continue;
        }
        match stand_ins.map(|minter| minter.mint(name)).transpose()?.flatten() {
            Some(value) => {
                vars.push(EnvVar::new(name.clone(), Origin::StandIn, secrets::Value::new(value)));
            }
            None => missing.push(Missing { name: name.clone(), want: Want::Generated }),
        }
    }
    for (names, want) in
        [(&recipe.env.required_local, Want::RequiredLocal), (&recipe.env.secrets, Want::Secret)]
    {
        for name in names {
            if let Some(value) = produced.0.get(name) {
                vars.push(EnvVar::new(name.clone(), Origin::Generated, secrets::Value::new(value)));
            } else if let Some(value) = secrets.lookup(name) {
                vars.push(EnvVar::new(name.clone(), Origin::Machine, value));
            } else {
                missing.push(Missing { name: name.clone(), want });
            }
        }
    }
    dedupe(&mut vars);
    Ok(Activation { vars, missing })
}

fn dedupe(vars: &mut Vec<EnvVar>) {
    let mut seen = std::collections::BTreeSet::new();
    vars.retain(|var| seen.insert(var.name.clone()));
}

/// Every variable a shell entering `home` should carry, for the person running this.
///
/// # Errors
/// [`crate::Error::Io`] when `.nodal/env` cannot be read,
/// [`crate::Error::SecretsPermissions`] when this person's secrets file is readable by
/// anybody else, and [`crate::Error::NoHomeDirectory`] when nothing says where the
/// state directory is.
pub fn entering(home: &Path) -> Result<Vec<(EnvName, String)>> {
    let mut pairs = files::read_dotenv(home)?;
    let Ok(manifest) = files::read_manifest(home) else { return Ok(pairs) };
    let source = MachineSecrets::open(MachineSecrets::path_in(&home::directory()?))?;
    for name in wanted(&manifest) {
        if pairs.iter().any(|(held, _)| *held == name) {
            continue;
        }
        if let Some(value) = source.lookup(&name) {
            pairs.push((name, value.expose().to_owned()));
        }
    }
    Ok(pairs)
}

fn wanted(manifest: &Manifest) -> Vec<EnvName> {
    let held = manifest
        .env
        .iter()
        .filter(|(_, origin)| **origin == Origin::Machine)
        .map(|(name, _)| name.clone());
    let unanswered = manifest
        .missing
        .iter()
        .filter(|missing| matches!(missing.want, Want::Secret | Want::RequiredLocal))
        .map(|missing| missing.name.clone());
    let mut names: Vec<EnvName> = held.chain(unanswered).collect();
    names.dedup();
    names
}
