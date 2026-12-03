use proptest::prelude::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use workspace_changes::{Input, Snapshot, select};

fn snapshot(files: &[(&str, serde_json::Value)]) -> Snapshot {
    Snapshot {
        files: files
            .iter()
            .map(|(path, value)| ((*path).into(), value.to_string()))
            .collect(),
        ..Snapshot::default()
    }
}

fn basic() -> Snapshot {
    snapshot(&[
        ("package.json", json!({"workspaces":["packages/*"]})),
        (
            "packages/app/package.json",
            json!({"name":"app","dependencies":{"core":"workspace:*"}}),
        ),
        ("packages/core/package.json", json!({"name":"core"})),
        ("packages/other/package.json", json!({"name":"other"})),
    ])
}

fn decisions(
    base: Snapshot,
    head: Snapshot,
    paths: &[&str],
) -> BTreeMap<String, workspace_changes::Decision> {
    select(&Input {
        base: Some(base),
        head,
        changed_files: paths.iter().map(|p| (*p).into()).collect(),
    })
    .unwrap()
}

#[test]
fn removed_edges_and_deleted_manifests_still_reach_consumers() {
    let base = basic();
    let mut head = base.clone();
    head.files.insert(
        "packages/app/package.json".into(),
        json!({"name":"app"}).to_string(),
    );
    head.files.remove("packages/core/package.json");
    let result = decisions(base, head, &["packages/core/package.json"]);
    assert!(result["app"].deploy);
    assert!(result["core"].deploy);
    assert!(!result["other"].deploy);
}

#[test]
fn local_aliases_and_all_dependency_fields() {
    for field in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ] {
        for value in [
            "workspace:core@*",
            "workspace:../core",
            "file:../core",
            "link:../core",
            "portal:../core",
            "npm:core@^1",
        ] {
            let mut head = basic();
            head.files.insert(
                "packages/app/package.json".into(),
                json!({"name":"app",field:{"alias":value}}).to_string(),
            );
            let result = decisions(head.clone(), head, &["packages/core/src/index.ts"]);
            assert!(result["app"].deploy, "{field} {value}");
            assert!(!result["other"].deploy);
        }
    }
}

#[test]
fn scoped_aliases_and_catalogs() {
    let mut head = basic();
    head.files.insert(
        "packages/core/package.json".into(),
        json!({"name":"@scope/core"}).to_string(),
    );
    for version in [
        "workspace:@scope/core@^",
        "npm:@scope/core@~1.0",
        "catalog:",
        "catalog:tools",
    ] {
        head.files.insert("pnpm-workspace.yaml".into(), "packages: ['packages/*']\ncatalog:\n  alias: 'workspace:@scope/core@*'\ncatalogs:\n  tools:\n    alias: 'npm:@scope/core@1'\n".into());
        head.files.insert(
            "packages/app/package.json".into(),
            json!({"name":"app","dependencies":{"alias":version}}).to_string(),
        );
        assert!(decisions(head.clone(), head.clone(), &["packages/core/index.ts"])["app"].deploy);
    }
}

#[test]
fn globs_exclusions_dotfiles_and_directory_boundaries() {
    let head = snapshot(&[
        (
            "package.json",
            json!({"workspaces":{"packages":["{packages,tools}/**", "!**/fixtures/**"]}}),
        ),
        ("packages/.hidden/package.json", json!({"name":"hidden"})),
        ("packages/app/package.json", json!({"name":"app"})),
        ("packages/app-other/package.json", json!({"name":"other"})),
        ("packages/fixtures/bad/package.json", json!(false)),
        ("packages/node_modules/bad/package.json", json!(false)),
        ("tools/deep/build/package.json", json!({"name":"build"})),
    ]);
    let result = decisions(
        head.clone(),
        head,
        &["packages/app-other/x", "packages/.hidden/世界\nfile.ts"],
    );
    assert_eq!(result.len(), 4);
    assert!(!result["app"].deploy);
    assert!(result["other"].deploy && result["hidden"].deploy);
}

#[test]
fn single_package_unnamed_workspaces_and_future_fields() {
    for root in [
        json!({}),
        json!({"name":"root","futurePackageManagerField":{"anything":true}}),
    ] {
        let head = snapshot(&[("package.json", root)]);
        assert!(
            decisions(head.clone(), head, &["source.ts"])
                .values()
                .all(|d| d.deploy)
        );
    }
    let mut head = basic();
    head.files
        .insert("packages/tool/package.json".into(), "{}".into());
    assert!(decisions(head.clone(), head, &["packages/tool/config.js"])["./packages/tool"].deploy);
}

#[test]
fn missing_history_and_broken_old_snapshots_select_everything() {
    for base in [None, Some(Snapshot::default())] {
        let result = select(&Input {
            base,
            head: basic(),
            changed_files: vec![],
        })
        .unwrap();
        assert!(result.values().all(|d| d.deploy && d.checks));
    }
}

#[test]
fn invalid_current_data_never_becomes_a_successful_skip() {
    for (path, value) in [
        ("package.json", "{} garbage"),
        ("package.json", r#"{"workspaces":["@(packages)/*"]}"#),
        ("packages/core/package.json", r#"{"name":""}"#),
        (
            "packages/core/package.json",
            r#"{"dependencies":{"core":123}}"#,
        ),
    ] {
        let mut head = basic();
        head.files.insert(path.into(), value.into());
        assert!(
            select(&Input {
                base: Some(basic()),
                head,
                changed_files: vec![]
            })
            .is_err(),
            "{path}: {value}"
        );
    }
    for path in ["../outside", "/absolute", "a/../b", "a\0b", "a//b"] {
        assert!(
            select(&Input {
                base: Some(basic()),
                head: basic(),
                changed_files: vec![path.into()]
            })
            .is_err()
        );
    }
}

#[test]
fn unresolved_local_edges_select_only_their_consumers() {
    for version in [
        "workspace:*",
        "file:../../outside",
        "file:../archive.tgz",
        "catalog:missing",
        "portal:/outside",
    ] {
        let mut head = basic();
        head.files.insert(
            "packages/core/package.json".into(),
            json!({"name":"core","dependencies":{"missing":version}}).to_string(),
        );
        let result = decisions(head.clone(), head, &[]);
        assert!(result["core"].deploy && result["app"].deploy);
        assert!(!result["other"].deploy);
    }
}

#[test]
fn global_inputs_and_check_only_rules_at_both_revisions() {
    let mut base = basic();
    base.config = serde_json::from_value(json!({"global":["old-config/**"],"targets":{
        "release":{"workspace":"app","deploy":["scripts/**"],"checks":["infra/**"]}
    }}))
    .unwrap();
    let mut head = base.clone();
    head.config.global = vec![];
    let checks = decisions(base.clone(), head.clone(), &["infra/main.tf"]);
    assert!(checks["release"].checks && !checks["release"].deploy);
    for path in [
        "old-config/x",
        "pnpm-lock.yaml",
        "bun.lockb",
        "scripts/deploy.sh",
    ] {
        assert!(decisions(base.clone(), head.clone(), &[path])["release"].deploy);
    }
}

#[test]
fn legacy_lerna_and_pnpm_take_their_workspace_patterns() {
    let mut head = basic();
    head.files.insert("package.json".into(), "{}".into());
    head.files.insert("lerna.json".into(), "{}".into());
    assert_eq!(decisions(head.clone(), head.clone(), &[]).len(), 3);
    head.files.insert(
        "pnpm-workspace.yaml".into(),
        "packages: ['packages/core']".into(),
    );
    assert_eq!(decisions(head.clone(), head, &[]).len(), 1);
}

#[test]
fn many_changes_are_not_truncated_and_results_are_deduplicated() {
    let paths = (0..500)
        .map(|i| format!("unrelated/{i}"))
        .chain(["packages/core/end.ts".into(), "packages/core/end.ts".into()])
        .collect();
    let result = select(&Input {
        base: Some(basic()),
        head: basic(),
        changed_files: paths,
    })
    .unwrap();
    assert_eq!(
        result["app"].reasons,
        BTreeSet::from(["packages/core/end.ts".into()])
    );
}

#[test]
fn duplicated_names_are_distinct_targets_and_ambiguous_consumers_include_both() {
    let mut head = basic();
    head.files.insert(
        "packages/second/package.json".into(),
        json!({"name":"core"}).to_string(),
    );
    let result = decisions(head.clone(), head.clone(), &["packages/second/index.ts"]);
    assert!(result["app"].deploy && result["./packages/second"].deploy);
    assert!(!result["./packages/core"].deploy);
    head.config =
        serde_json::from_value(json!({"targets":{"all-core":{"workspace":"core"}}})).unwrap();
    assert!(decisions(head.clone(), head, &["packages/second/index.ts"])["all-core"].deploy);
}

#[test]
fn local_packages_outside_workspaces_and_links_without_manifests() {
    let mut head = basic();
    head.files.insert("packages/app/package.json".into(), json!({"name":"app","dependencies":{"helper":"file:../../scripts/helper","linked":"link:../../scripts/link"}}).to_string());
    head.files.insert(
        "scripts/helper/package.json".into(),
        json!({"name":"helper","dependencies":{"core":"workspace:*"}}).to_string(),
    );
    for path in [
        "scripts/helper/build.js",
        "scripts/link/script.js",
        "packages/core/source.js",
    ] {
        let result = decisions(head.clone(), head.clone(), &[path]);
        assert!(result["app"].deploy);
        assert!(!result["other"].deploy);
        assert!(!result.contains_key("helper"));
    }
}

#[test]
fn yarn_and_bun_catalogs_and_included_configuration_inputs() {
    let mut head = basic();
    head.files.insert(
        "packages/app/package.json".into(),
        json!({"name":"app","dependencies":{"alias":"catalog:"}}).to_string(),
    );
    head.files.insert(
        ".yarnrc.yml".into(),
        "catalogs:\n  default:\n    alias: 'workspace:core@*'".into(),
    );
    assert!(decisions(head.clone(), head.clone(), &["packages/core/x"])["app"].deploy);
    head.files.remove(".yarnrc.yml");
    head.files.insert(
        "package.json".into(),
        json!({"workspaces":{"packages":["packages/*"],"catalog":{"alias":"workspace:core@*"}}})
            .to_string(),
    );
    assert!(decisions(head.clone(), head.clone(), &["packages/core/x"])["app"].deploy);
    head.files.insert(
        "pnpm-workspace.yaml".into(),
        "packages: ['packages/*']\ninclude:\n  ./.config/catalog.yaml: [catalogs]".into(),
    );
    assert!(
        decisions(head.clone(), head, &[".config/catalog.yaml"])
            .values()
            .all(|d| d.deploy)
    );
}

#[test]
fn unsupported_globs_and_future_protocols_never_silently_drop_dependencies() {
    for pattern in ["!(excluded)/**", "packages/{1..3}", "packages/@(foo|bar)"] {
        let mut head = basic();
        head.files.insert(
            "package.json".into(),
            json!({"workspaces":["packages/*",pattern]}).to_string(),
        );
        assert!(
            select(&Input {
                base: Some(basic()),
                head,
                changed_files: vec![]
            })
            .is_err()
        );
    }
    let mut head = basic();
    head.files.insert(
        "packages/core/package.json".into(),
        json!({"name":"core","dependencies":{"new":"future-protocol:local-code"}}).to_string(),
    );
    assert!(decisions(head.clone(), head, &[])["app"].deploy);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]
    #[test]
    fn versioned_graphs_match_independent_reverse_reachability(
        size in 1usize..32,
        before in prop::collection::vec((0usize..32, 0usize..32), 0..150),
        after in prop::collection::vec((0usize..32, 0usize..32), 0..150),
        changed in 0usize..32,
    ) {
        let changed = changed % size;
        let mut snapshots = Vec::new();
        let mut expected = BTreeSet::new();
        for edges in [&before, &after] {
            let mut snapshot = Snapshot::default();
            snapshot.files.insert("package.json".into(), json!({"workspaces":["packages/*"]}).to_string());
            for i in 0..size {
                let deps: BTreeMap<_, _> = edges.iter().filter(|(from, _)| from % size == i)
                    .map(|(_, to)| (format!("p{}", to % size), "workspace:*")).collect();
                snapshot.files.insert(format!("packages/p{i}/package.json"), json!({"name":format!("p{i}"),"dependencies":deps}).to_string());
            }
            snapshots.push(snapshot);
            let mut reachable = BTreeSet::from([changed]);
            loop {
                let previous = reachable.len();
                for (from, to) in edges {
                    if reachable.contains(&(to % size)) { reachable.insert(from % size); }
                }
                if previous == reachable.len() { break; }
            }
            expected.extend(reachable);
        }
        let head = snapshots.pop().unwrap();
        let base = snapshots.pop().unwrap();
        let result = decisions(base, head, &[&format!("packages/p{changed}/index.ts")]);
        for i in 0..size { prop_assert_eq!(result[&format!("p{i}")].deploy, expected.contains(&i)); }
    }
}
