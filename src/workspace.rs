use globset::{GlobBuilder, GlobMatcher};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn valid_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\0')
        || path
            .split('/')
            .any(|part| part == ".." || part == "." || part.is_empty())
    {
        return Err(format!("Expected a repository-relative path: {path:?}"));
    }
    Ok(())
}

pub(crate) struct Patterns {
    positive: Vec<GlobMatcher>,
    negative: Vec<GlobMatcher>,
}

impl Patterns {
    pub fn new(patterns: &[String]) -> Result<Self, String> {
        let mut result = Self {
            positive: Vec::new(),
            negative: Vec::new(),
        };
        for pattern in patterns {
            if ["!(", "@(", "+(", "?(", "*("]
                .iter()
                .any(|p| pattern.contains(p))
                || (pattern.contains('{') && pattern.contains(".."))
            {
                return Err(format!("Unsupported workspace/input glob: {pattern:?}"));
            }
            let (excluded, pattern) = pattern
                .strip_prefix('!')
                .map_or((false, pattern.as_str()), |p| (true, p));
            let pattern = pattern
                .strip_prefix("./")
                .unwrap_or(pattern)
                .trim_end_matches('/');
            if pattern.is_empty()
                || pattern.starts_with('/')
                || pattern.contains('\0')
                || pattern.split('/').any(|p| p == "..")
                || ["!(", "@(", "+(", "?(", "*("]
                    .iter()
                    .any(|p| pattern.contains(p))
            {
                return Err(format!("Unsupported workspace/input glob: {pattern:?}"));
            }
            let matcher = GlobBuilder::new(pattern)
                .literal_separator(true)
                .backslash_escape(true)
                .build()
                .map_err(|error| format!("Invalid glob {pattern:?}: {error}"))?
                .compile_matcher();
            if excluded {
                result.negative.push(matcher);
            } else {
                result.positive.push(matcher);
            }
        }
        Ok(result)
    }

    pub fn matches(&self, path: &str) -> bool {
        self.positive.iter().any(|p| p.is_match(path))
            && !self.negative.iter().any(|p| p.is_match(path))
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    name: Option<String>,
    #[serde(default)]
    workspaces: Option<Value>,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
    #[serde(default)]
    dev_dependencies: BTreeMap<String, String>,
    #[serde(default)]
    optional_dependencies: BTreeMap<String, String>,
    #[serde(default)]
    peer_dependencies: BTreeMap<String, String>,
}

impl Manifest {
    fn dependencies(&self) -> impl Iterator<Item = (&String, &String)> {
        self.dependencies
            .iter()
            .chain(&self.dev_dependencies)
            .chain(&self.optional_dependencies)
            .chain(&self.peer_dependencies)
    }
}

#[derive(Default, Deserialize)]
struct WorkspaceConfig {
    packages: Option<Vec<String>>,
    #[serde(default)]
    include: BTreeMap<String, Value>,
    #[serde(default)]
    catalog: BTreeMap<String, String>,
    #[serde(default)]
    catalogs: BTreeMap<String, BTreeMap<String, String>>,
}

impl WorkspaceConfig {
    fn version<'a>(&'a self, name: &str, version: &'a str) -> Result<&'a str, String> {
        let Some(catalog) = version.strip_prefix("catalog:") else {
            return Ok(version);
        };
        let values = if catalog.is_empty() || catalog == "default" {
            self.catalogs.get("default").or(Some(&self.catalog))
        } else {
            self.catalogs.get(catalog)
        };
        values
            .and_then(|c| c.get(name))
            .map(String::as_str)
            .ok_or_else(|| format!("Unresolved catalog dependency {name}: {version}"))
    }
}

struct Package {
    inputs: BTreeSet<String>,
    dependencies: BTreeSet<String>,
    unresolved: BTreeSet<String>,
}

pub(crate) struct Graph {
    packages: BTreeMap<String, Package>,
    aliases: BTreeMap<String, BTreeSet<String>>,
    pub targets: BTreeMap<String, String>,
    pub global_inputs: BTreeSet<String>,
}

fn json<T: serde::de::DeserializeOwned>(source: &str, path: &str) -> Result<T, String> {
    serde_json::from_str(source.strip_prefix('\u{feff}').unwrap_or(source))
        .map_err(|error| format!("Invalid {path}: {error}"))
}

fn local_path(directory: &str, relative: &str) -> Option<String> {
    if relative.starts_with('/') || relative.contains('\\') || relative.contains('\0') {
        return None;
    }
    let mut parts: Vec<_> = directory.split('/').filter(|p| !p.is_empty()).collect();
    for part in relative.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn alias_name(value: &str) -> &str {
    if let Some(scoped) = value.strip_prefix('@') {
        scoped.find('@').map_or(value, |at| &value[..at + 1])
    } else {
        value.split('@').next().unwrap_or(value)
    }
}

fn path_id(directory: &str) -> String {
    if directory.is_empty() {
        ".".into()
    } else {
        format!("./{directory}")
    }
}

impl Graph {
    pub fn new(files: &BTreeMap<String, String>) -> Result<Self, String> {
        for path in files.keys() {
            valid_path(path)?;
        }
        let root: Manifest = json(
            files
                .get("package.json")
                .ok_or("Missing root package.json")?,
            "package.json",
        )?;
        let mut config: WorkspaceConfig = if let Some(source) = files
            .get("pnpm-workspace.yaml")
            .or_else(|| files.get(".yarnrc.yml"))
        {
            serde_yaml_ng::from_str(source)
                .map_err(|error| format!("Invalid workspace YAML: {error}"))?
        } else {
            WorkspaceConfig::default()
        };
        let mut global_inputs = BTreeSet::new();
        for path in config.include.keys() {
            let path =
                local_path("", path).ok_or("Workspace include must be repository-relative")?;
            valid_path(&path)?;
            global_inputs.insert(path);
        }
        if let Some(workspaces) = root.workspaces.as_ref().filter(|v| v.is_object()) {
            let bun: WorkspaceConfig = serde_json::from_value(workspaces.clone())
                .map_err(|error| format!("Invalid workspaces: {error}"))?;
            config.catalog.extend(bun.catalog);
            config.catalogs.extend(bun.catalogs);
        }
        let patterns = if let Some(packages) = &config.packages {
            packages.clone()
        } else if let Some(workspaces) = &root.workspaces {
            let value = workspaces
                .as_object()
                .and_then(|object| object.get("packages"))
                .unwrap_or(workspaces);
            serde_json::from_value::<Vec<String>>(value.clone())
                .map_err(|_| "Expected a workspaces array or workspaces.packages array")?
        } else if let Some(source) = files.get("lerna.json") {
            let value: Value = json(source, "lerna.json")?;
            value
                .get("packages")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()
                .map_err(|_| "Expected lerna packages array")?
                .unwrap_or_else(|| vec!["packages/*".into()])
        } else {
            vec![".".into()]
        };
        let patterns = Patterns::new(&if patterns.is_empty() {
            vec![".".into()]
        } else {
            patterns
        })?;
        let mut manifests = BTreeMap::from([(String::new(), root)]);
        let mut selected = BTreeSet::new();
        for (path, source) in files {
            let directory = if path == "package.json" {
                ""
            } else if let Some(dir) = path.strip_suffix("/package.json") {
                dir
            } else {
                continue;
            };
            if directory
                .split('/')
                .any(|p| p == "node_modules" || p == ".git")
                || !patterns.matches(if directory.is_empty() { "." } else { directory })
            {
                continue;
            }
            let manifest: Manifest = json(source, path)?;
            selected.insert(directory.to_string());
            manifests.insert(directory.to_string(), manifest);
        }
        if selected.is_empty() {
            return Err("Workspace patterns matched no package manifests".into());
        }
        // file/portal dependencies may be outside the declared workspaces. Read only
        // reachable manifests, never unrelated test fixtures with invalid JSON.
        let mut pending: Vec<_> = manifests.keys().cloned().collect();
        while let Some(directory) = pending.pop() {
            let mut additions = BTreeMap::new();
            for (name, original) in manifests[&directory].dependencies() {
                let Ok(version) = config.version(name, original) else {
                    continue;
                };
                let Some(relative) = ["file:", "portal:"]
                    .iter()
                    .find_map(|prefix| version.strip_prefix(prefix))
                else {
                    continue;
                };
                let Some(path) = local_path(&directory, relative) else {
                    continue;
                };
                if manifests.contains_key(&path) {
                    continue;
                }
                let file = format!("{path}/package.json");
                if let Some(source) = files.get(&file) {
                    additions.insert(path, json::<Manifest>(source, &file)?);
                }
            }
            for (path, manifest) in additions {
                pending.push(path.clone());
                manifests.insert(path, manifest);
            }
        }
        let mut aliases: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (directory, manifest) in &manifests {
            if let Some(name) = &manifest.name {
                if name.is_empty() || name.starts_with('.') {
                    return Err(format!("Invalid package name at {directory}/package.json"));
                }
                aliases
                    .entry(name.clone())
                    .or_default()
                    .insert(directory.clone());
            }
        }
        let targets = selected
            .into_iter()
            .map(|directory| {
                let name = manifests[&directory]
                    .name
                    .as_ref()
                    .filter(|name| aliases[*name].len() == 1)
                    .cloned()
                    .unwrap_or_else(|| path_id(&directory));
                (name, directory)
            })
            .collect();
        let mut packages = BTreeMap::new();
        for (directory, manifest) in &manifests {
            let mut package = Package {
                inputs: BTreeSet::from([directory.clone()]),
                dependencies: BTreeSet::new(),
                unresolved: BTreeSet::new(),
            };
            for (dependency, original) in manifest.dependencies() {
                if let Some(paths) = aliases.get(dependency) {
                    package.dependencies.extend(paths.iter().cloned());
                }
                let version = match config.version(dependency, original) {
                    Ok(value) => value,
                    Err(error) => {
                        package.unresolved.insert(error);
                        continue;
                    }
                };
                let local = ["workspace:", "file:", "link:", "portal:"]
                    .iter()
                    .find_map(|prefix| version.strip_prefix(prefix).map(|v| (*prefix, v)));
                if let Some((protocol, value)) = local {
                    let mut found = false;
                    if value.starts_with('.') || protocol != "workspace:" {
                        if let Some(path) = local_path(directory, value) {
                            if manifests.contains_key(&path) {
                                package.dependencies.insert(path.clone());
                                found = true;
                            } else if protocol == "link:"
                                || (protocol == "file:" && files.contains_key(&path))
                            {
                                found = true;
                            }
                            package.inputs.insert(path);
                        }
                    } else if let Some(paths) = aliases
                        .get(alias_name(value))
                        .or_else(|| aliases.get(dependency))
                    {
                        package.dependencies.extend(paths.iter().cloned());
                        found = true;
                    }
                    if !found {
                        package.unresolved.insert(format!(
                            "Unresolved local dependency {dependency}: {version}"
                        ));
                    }
                } else if let Some(paths) = version
                    .strip_prefix("npm:")
                    .and_then(|value| aliases.get(alias_name(value)))
                {
                    package.dependencies.extend(paths.iter().cloned());
                } else if let Some((protocol, _)) = version.split_once(':')
                    && ![
                        "npm",
                        "http",
                        "https",
                        "git",
                        "git+https",
                        "git+http",
                        "git+ssh",
                        "ssh",
                        "github",
                        "gitlab",
                        "bitbucket",
                        "gist",
                    ]
                    .contains(&protocol)
                {
                    package.unresolved.insert(format!(
                        "Unsupported dependency protocol for {dependency}: {version}"
                    ));
                }
            }
            packages.insert(directory.clone(), package);
        }
        Ok(Self {
            packages,
            aliases,
            targets,
            global_inputs,
        })
    }

    pub fn closure(&self, name: &str) -> Result<BTreeSet<String>, String> {
        let mut seen = BTreeSet::new();
        let mut inputs = BTreeSet::new();
        let mut pending: Vec<_> = if let Some(path) = self.targets.get(name) {
            vec![path.clone()]
        } else if let Some(paths) = self.aliases.get(name) {
            paths.iter().cloned().collect()
        } else {
            return Err(format!("Unresolved workspace: {name}"));
        };
        while let Some(path) = pending.pop() {
            if !seen.insert(path.clone()) {
                continue;
            }
            let package = &self.packages[&path];
            if let Some(reason) = package.unresolved.first() {
                return Err(reason.clone());
            }
            inputs.extend(package.inputs.iter().cloned());
            pending.extend(package.dependencies.iter().cloned());
        }
        Ok(inputs)
    }
}
