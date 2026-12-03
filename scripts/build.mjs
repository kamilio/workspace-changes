import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

process.chdir(fileURLToPath(new URL("..", import.meta.url)));
mkdirSync(".work", { recursive: true });
for (const [command, args] of [
	[
		"cargo",
		[
			"build",
			"--locked",
			"--release",
			"--target",
			"wasm32-unknown-unknown",
			"--target-dir",
			"target",
		],
	],
	[
		"wasm-bindgen",
		[
			"--target",
			"nodejs",
			"--out-dir",
			"dist",
			"--out-name",
			"workspace_changes",
			"target/wasm32-unknown-unknown/release/workspace_changes.wasm",
		],
	],
]) {
	const result = spawnSync(command, args, {
		stdio: "inherit",
		env: { ...process.env, TMPDIR: `${process.cwd()}/.work` },
	});
	if (result.error) throw result.error;
	if (result.status !== 0) process.exit(result.status || 1);
}

// The npm tarball contains compiled Rust dependencies, so retain their notices.
const metadata = JSON.parse(
	execFileSync(
		"cargo",
		[
			"metadata",
			"--locked",
			"--format-version=1",
			"--filter-platform=wasm32-unknown-unknown",
		],
		{ encoding: "utf8" },
	),
);
const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
const included = new Set([metadata.resolve.root]);
for (const id of included) {
	for (const dependency of nodes.get(id).deps) {
		if (dependency.dep_kinds.some((kind) => kind.kind !== "dev"))
			included.add(dependency.pkg);
	}
}
const notices = [];
for (const pkg of metadata.packages.filter(
	(pkg) => included.has(pkg.id) && pkg.id !== metadata.resolve.root,
)) {
	const directory = dirname(pkg.manifest_path);
	const licenses = new Set(
		readdirSync(directory).filter((name) =>
			/^(LICENSE|COPYING)([.-]|$)/i.test(name),
		),
	);
	if (pkg.license_file) licenses.add(pkg.license_file);
	if (!licenses.size)
		throw new Error(`Missing bundled license for ${pkg.name}`);
	notices.push(
		`${pkg.name} ${pkg.version} (${pkg.license})\n${[...licenses]
			.sort()
			.map((name) => readFileSync(join(directory, name), "utf8"))
			.join("\n")}`,
	);
}
writeFileSync(
	"dist/THIRD-PARTY-LICENSES",
	`${notices.join("\n\n--------------------\n\n")}\n`,
);
