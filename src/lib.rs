//! Dependency-aware change selection with no filesystem, network, or CI dependency.
//!
//! Supply Git-relative UTF-8 paths and the manifests at both revisions. Dependency
//! names are resolved conservatively, independent of semver: an extra build is
//! preferable to missing a local consumer. Missing history selects every target.
//! Invalid current manifests/configuration return an error; invalid old snapshots
//! and unresolved local dependencies select work conservatively.

mod workspace;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use workspace::{Graph, Patterns, valid_path};

/// A repository snapshot. Files need only contain package.json manifests,
/// pnpm-workspace.yaml, and lerna.json, retaining their repository-relative paths.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub config: Config,
}

/// Global inputs are additional to package-manager manifests and lockfiles.
/// Empty targets select each discovered workspace, keyed by package name (or
/// ./directory for an unnamed workspace). A single-package repository is supported.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub global: Vec<String>,
    #[serde(default)]
    pub targets: BTreeMap<String, Rule>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub workspace: String,
    #[serde(default)]
    pub deploy: Vec<String>,
    #[serde(default)]
    pub checks: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Input {
    pub head: Snapshot,
    #[serde(default)]
    pub base: Option<Snapshot>,
    pub changed_files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Decision {
    pub checks: bool,
    pub deploy: bool,
    pub reasons: BTreeSet<String>,
}

fn all(reason: impl Into<String>) -> Decision {
    Decision {
        checks: true,
        deploy: true,
        reasons: BTreeSet::from([reason.into()]),
    }
}

const GLOBAL: &[&str] = &[
    "package.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "bun.lock",
    "bun.lockb",
    "lerna.json",
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    "bunfig.toml",
    ".pnpmfile.cjs",
    ".pnpmfile.mjs",
];

fn rules(snapshot: &Snapshot, graph: &Graph) -> BTreeMap<String, Rule> {
    if !snapshot.config.targets.is_empty() {
        return snapshot.config.targets.clone();
    }
    graph
        .targets
        .keys()
        .map(|name| {
            (
                name.clone(),
                Rule {
                    workspace: name.clone(),
                    ..Rule::default()
                },
            )
        })
        .collect()
}

fn validate(config: &Config) -> Result<(), String> {
    Patterns::new(&config.global)?;
    for (name, rule) in &config.targets {
        if name.is_empty() || rule.workspace.is_empty() {
            return Err("Target names and workspaces must not be empty".into());
        }
        Patterns::new(&rule.deploy)?;
        Patterns::new(&rule.checks)?;
    }
    Ok(())
}

/// Select targets affected in either revision, including removed dependency edges.
/// Callers must supply the complete changed-file list, with both sides of renames.
pub fn select(input: &Input) -> Result<BTreeMap<String, Decision>, String> {
    for path in &input.changed_files {
        valid_path(path)?;
    }
    validate(&input.head.config)?;
    let current = Graph::new(&input.head.files)?;
    let mut targets = rules(&input.head, &current);
    let previous = input.base.as_ref().map(|base| {
        validate(&base.config)?;
        Graph::new(&base.files)
    });
    let old = match previous {
        Some(Ok(graph)) => graph,
        other => {
            let reason = match other {
                Some(Err(error)) => format!("Base snapshot unavailable: {error}"),
                _ => "No trusted base snapshot".into(),
            };
            return Ok(targets
                .keys()
                .map(|name| (name.clone(), all(&reason)))
                .collect());
        }
    };
    let base = input.base.as_ref().expect("validated base");
    let old_rules = rules(base, &old);
    if input.head.config.targets.is_empty() && base.config.targets.is_empty() {
        for (name, rule) in &old_rules {
            targets.entry(name.clone()).or_insert_with(|| rule.clone());
        }
    }
    let mut result = BTreeMap::new();
    for name in targets.keys() {
        let mut decision = Decision::default();
        for (snapshot, graph, target_rules) in
            [(base, &old, &old_rules), (&input.head, &current, &targets)]
        {
            let Some(rule) = target_rules.get(name) else {
                decision = all("Target newly configured");
                break;
            };
            let directories = match graph.closure(&rule.workspace) {
                Ok(value) => value,
                Err(error) => {
                    decision = all(error);
                    break;
                }
            };
            let global = Patterns::new(&snapshot.config.global)?;
            let deploy = Patterns::new(&rule.deploy)?;
            let checks = Patterns::new(&rule.checks)?;
            for path in &input.changed_files {
                if GLOBAL.contains(&path.as_str())
                    || path.starts_with(".yarn/")
                    || path.starts_with("patches/")
                    || graph.global_inputs.contains(path)
                    || global.matches(path)
                    || deploy.matches(path)
                    || directories.iter().any(|dir| {
                        dir.is_empty()
                            || path == dir
                            || path
                                .strip_prefix(dir)
                                .is_some_and(|rest| rest.starts_with('/'))
                    })
                {
                    decision.deploy = true;
                    decision.reasons.insert(path.clone());
                } else if checks.matches(path) {
                    decision.reasons.insert(path.clone());
                }
            }
        }
        decision.checks = !decision.reasons.is_empty();
        result.insert(name.clone(), decision);
    }
    Ok(result)
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::*;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(js_name = select)]
    pub fn select_js(input: &str) -> Result<String, JsValue> {
        let input =
            serde_json::from_str(input).map_err(|error| JsValue::from_str(&error.to_string()))?;
        let result = select(&input).map_err(|error| JsValue::from_str(&error))?;
        serde_json::to_string(&result).map_err(|error| JsValue::from_str(&error.to_string()))
    }
}
