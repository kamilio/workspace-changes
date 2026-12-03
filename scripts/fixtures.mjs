// Refresh explicitly, then commit the pinned, reduced public manifests. Tests are offline.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, posix } from "node:path";
import { minimatch } from "minimatch";
import { parse } from "yaml";

const repositories = [
	"babel/babel",
	"yarnpkg/berry",
	"pnpm/pnpm",
	"vitejs/vite",
	"vitest-dev/vitest",
	"facebook/react",
	"lerna/lerna",
	"vercel/turborepo",
	"sveltejs/svelte",
	"oven-sh/bun",
];
const fields = [
	"name",
	"workspaces",
	"dependencies",
	"devDependencies",
	"optionalDependencies",
	"peerDependencies",
];
const api = (path) =>
	JSON.parse(
		execFileSync("gh", ["api", path], { maxBuffer: 32 * 1024 * 1024 }),
	);
function treePaths(repository, sha, prefix = "") {
	const tree = api(`repos/${repository}/git/trees/${sha}?recursive=1`);
	if (!tree.truncated)
		return tree.tree
			.filter((entry) => entry.type === "blob")
			.map((entry) => prefix + entry.path);
	return api(`repos/${repository}/git/trees/${sha}`).tree.flatMap((entry) =>
		entry.type === "tree"
			? treePaths(repository, entry.sha, `${prefix}${entry.path}/`)
			: entry.type === "blob"
				? [prefix + entry.path]
				: [],
	);
}
const directory = new URL("../tests/fixtures/", import.meta.url);
mkdirSync(directory, { recursive: true });

for (const repository of repositories.filter(
	(repo) => !process.argv[2] || repo === process.argv[2],
)) {
	const commit = api(`repos/${repository}/commits/HEAD`).sha;
	const paths = new Set(treePaths(repository, commit));
	async function source(path) {
		const response = await fetch(
			`https://raw.githubusercontent.com/${repository}/${commit}/${path}`,
		);
		if (!response.ok)
			throw new Error(`${repository}/${path}: ${response.status}`);
		return response.text();
	}
	const root = JSON.parse(await source("package.json"));
	const files = {};
	if (paths.has(".yarnrc.yml"))
		files[".yarnrc.yml"] = await source(".yarnrc.yml");
	let patterns = root.workspaces?.packages ?? root.workspaces;
	if (paths.has("pnpm-workspace.yaml")) {
		files["pnpm-workspace.yaml"] = await source("pnpm-workspace.yaml");
		patterns = parse(files["pnpm-workspace.yaml"]).packages ?? patterns;
	}
	if (paths.has("lerna.json")) {
		files["lerna.json"] = await source("lerna.json");
		patterns ??= JSON.parse(files["lerna.json"]).packages ?? ["packages/*"];
	}
	patterns ??= ["."];
	const positives = patterns.filter((p) => !p.startsWith("!"));
	const negatives = patterns
		.filter((p) => p.startsWith("!"))
		.map((p) => p.slice(1));
	const selected = [...paths]
		.filter((path) => {
			if (path !== "package.json" && !path.endsWith("/package.json"))
				return false;
			if (path.split("/").some((p) => p === "node_modules" || p === ".git"))
				return false;
			const dir = dirname(path);
			return (
				positives.some((p) =>
					minimatch(dir, p.replace(/^\.\//, "").replace(/\/$/, ""), {
						dot: true,
					}),
				) && !negatives.some((p) => minimatch(dir, p, { dot: true }))
			);
		})
		.sort();
	const pending = [...new Set(["package.json", ...selected])];
	const queued = new Set(pending);
	await Promise.all(
		Array.from({ length: 8 }, async () => {
			while (pending.length) {
				const path = pending.pop();
				const manifest =
					path === "package.json" ? root : JSON.parse(await source(path));
				files[path] = JSON.stringify(
					Object.fromEntries(
						fields
							.filter((key) => key in manifest)
							.map((key) => [key, manifest[key]]),
					),
				);
				for (const field of [
					"dependencies",
					"devDependencies",
					"optionalDependencies",
					"peerDependencies",
				]) {
					for (const version of Object.values(manifest[field] ?? {})) {
						const match = /^(?:file|portal):(.+)$/.exec(version);
						if (!match) continue;
						const local = posix.join(dirname(path), match[1], "package.json");
						if (paths.has(local) && !queued.has(local)) {
							queued.add(local);
							pending.push(local);
						}
					}
				}
			}
		}),
	);
	const licensePath = [
		"LICENSE",
		"LICENSE.md",
		"LICENSE-MIT",
		"LICENSE.txt",
	].find((path) => paths.has(path));
	if (!licensePath) throw new Error(`Missing license: ${repository}`);
	const fixture = {
		repository,
		commit,
		licensePath,
		license: await source(licensePath),
		selected,
		files: Object.fromEntries(
			Object.entries(files).sort(([a], [b]) => a.localeCompare(b)),
		),
	};
	writeFileSync(
		new URL(`${repository.replace("/", "-")}.json`, directory),
		`${JSON.stringify(fixture, null, 2)}\n`,
	);
	console.log(`${repository}@${commit}: ${selected.length} workspaces`);
}
