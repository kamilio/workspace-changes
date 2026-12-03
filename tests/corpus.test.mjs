import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { posix } from "node:path";
import { test } from "node:test";
import { parse } from "yaml";
import { select } from "../index.cjs";

const directory = new URL("./fixtures/", import.meta.url);
const fixtures = readdirSync(directory)
	.filter((name) => name.endsWith(".json"))
	.sort();
assert.equal(fixtures.length, 10, "The entire pinned corpus must be present");

// Independent oracle: reverse graph traversal, rather than the Rust target closures.
function reference(fixture) {
	const manifests = new Map(
		Object.entries(fixture.files)
			.filter(
				([path]) => path === "package.json" || path.endsWith("/package.json"),
			)
			.map(([path, source]) => [posix.dirname(path), JSON.parse(source)]),
	);
	const aliases = new Map();
	for (const [directory, manifest] of manifests) {
		if (manifest.name)
			aliases.set(manifest.name, [
				...(aliases.get(manifest.name) ?? []),
				directory,
			]);
	}
	const packages = new Map(
		fixture.selected.map((path) => {
			const directory = posix.dirname(path);
			const manifest = manifests.get(directory);
			const name =
				manifest.name && aliases.get(manifest.name).length === 1
					? manifest.name
					: directory === "."
						? "."
						: `./${directory}`;
			return [name, { directory, manifest }];
		}),
	);
	const consumers = new Map(
		[...manifests.keys()].map((directory) => [directory, new Set()]),
	);
	const config =
		fixture.files["pnpm-workspace.yaml"] ?? fixture.files[".yarnrc.yml"];
	const catalogs = config ? parse(config) : {};
	function edge(dependency, consumer) {
		consumers.get(dependency)?.add(consumer);
	}
	function namedEdge(dependency, consumer) {
		for (const dir of aliases.get(dependency) ?? []) edge(dir, consumer);
	}
	for (const [directory, manifest] of manifests) {
		for (const field of [
			"dependencies",
			"devDependencies",
			"optionalDependencies",
			"peerDependencies",
		]) {
			for (const [dependency, original] of Object.entries(
				manifest[field] ?? {},
			)) {
				namedEdge(dependency, directory);
				let version = original;
				if (version.startsWith("catalog:")) {
					const catalog = version.slice(8);
					version =
						(!catalog || catalog === "default"
							? (catalogs.catalogs?.default ?? catalogs.catalog)
							: catalogs.catalogs?.[catalog])?.[dependency] ?? "";
				}
				const match = /^(workspace|file|link|portal|npm):(.*)$/.exec(version);
				if (!match) continue;
				const [, protocol, value] = match;
				if (
					value.startsWith(".") ||
					["file", "link", "portal"].includes(protocol)
				) {
					edge(posix.normalize(posix.join(directory, value)), directory);
				} else {
					const at = value.lastIndexOf("@");
					namedEdge(at > 0 ? value.slice(0, at) : value, directory);
				}
			}
		}
	}
	return {
		packages,
		affected(path) {
			const directories = new Set(
				[...manifests.keys()].filter(
					(dir) => dir === "." || path.startsWith(`${dir}/`),
				),
			);
			for (const directory of directories)
				for (const consumer of consumers.get(directory) ?? [])
					directories.add(consumer);
			return new Set(
				[...packages]
					.filter(([, pkg]) => directories.has(pkg.directory))
					.map(([name]) => name),
			);
		},
	};
}

for (const filename of fixtures) {
	const fixture = JSON.parse(
		readFileSync(new URL(filename, directory), "utf8"),
	);
	test(`${fixture.repository}: every workspace change and structural changes at ${fixture.commit}`, (t) => {
		assert.match(fixture.commit, /^[a-f0-9]{40}$/);
		assert.ok(fixture.license.length > 100);
		const oracle = reference(fixture);
		const head = { files: fixture.files };
		const baseline = select({ head, base: head, changedFiles: [] });
		assert.deepEqual(
			Object.keys(baseline).sort(),
			[...oracle.packages.keys()].sort(),
			"workspace discovery",
		);
		const conservative = new Set(
			Object.keys(baseline).filter((name) => baseline[name].deploy),
		);
		for (const [changed, pkg] of oracle.packages) {
			const path = posix.join(pkg.directory, "__changed_source__.ts");
			const actual = select({ head, base: head, changedFiles: [path] });
			const expected = oracle.affected(path);
			for (const name of oracle.packages.keys()) {
				// Nested workspace ownership is intentionally conservative too.
				const directory = oracle.packages.get(name).directory;
				const ownsPath = directory === "." || path.startsWith(`${directory}/`);
				assert.equal(
					actual[name].deploy,
					expected.has(name) || conservative.has(name) || ownsPath,
					`${changed} changed; ${name} decision: ${JSON.stringify(actual[name])}`,
				);
			}
		}
		// Remove a real manifest and verify its old consumers still rebuild.
		const removed = fixture.selected.find((path) => path !== "package.json");
		if (removed && fixture.selected.length > 1) {
			const files = { ...fixture.files };
			delete files[removed];
			const result = select({
				head: { files },
				base: head,
				changedFiles: [removed],
			});
			for (const consumer of oracle.affected(removed))
				assert.equal(
					result[consumer].deploy,
					true,
					`deletion reaches ${consumer}`,
				);
		}
		const unavailable = select({ head, changedFiles: [] });
		assert.ok(Object.values(unavailable).every((d) => d.deploy));
		const global = select({ head, base: head, changedFiles: ["package.json"] });
		assert.ok(Object.values(global).every((d) => d.deploy));
		t.diagnostic(
			`${oracle.packages.size} workspace mutations; ${conservative.size} targets conservatively selected for unresolved local inputs`,
		);
	});
}
