"use strict";
const { spawnSync } = require("node:child_process");
const wasm = require("./dist/workspace_changes.js");
const utf8 = new TextDecoder("utf-8", { fatal: true });

/** Pure snapshot selection; dependency analysis runs in Rust/WebAssembly. */
exports.select = function select(input) {
	// JSON preserves arbitrary package names such as __proto__ as own properties.
	try {
		return JSON.parse(wasm.select(JSON.stringify(input)));
	} catch (error) {
		throw error instanceof Error ? error : new Error(String(error));
	}
};

function git(cwd, args, input) {
	const result = spawnSync("git", args, {
		cwd,
		input,
		maxBuffer: 128 * 1024 * 1024,
	});
	if (result.error) throw result.error;
	if (result.status !== 0)
		throw new Error(
			`git ${args[0]} failed: ${utf8.decode(result.stderr).trim()}`,
		);
	return result.stdout;
}

function revision(cwd, ref) {
	if (typeof ref !== "string" || !ref)
		throw new Error("Expected a Git revision");
	return utf8
		.decode(
			git(cwd, [
				"rev-parse",
				"--verify",
				"--end-of-options",
				`${ref}^{commit}`,
			]),
		)
		.trim();
}

function snapshot(cwd, ref, configPath) {
	const paths = utf8
		.decode(git(cwd, ["ls-tree", "-r", "--name-only", "-z", ref]))
		.split("\0")
		.filter(
			(path) =>
				path === "package.json" ||
				path.endsWith("/package.json") ||
				path === "pnpm-workspace.yaml" ||
				path === ".yarnrc.yml" ||
				path === "lerna.json" ||
				path === configPath,
		);
	const output = git(
		cwd,
		["cat-file", "--batch", "-z"],
		Buffer.from(paths.map((path) => `${ref}:${path}\0`).join("")),
	);
	const files = Object.create(null);
	let offset = 0;
	for (const path of paths) {
		const end = output.indexOf(10, offset);
		const header = output.subarray(offset, end).toString("ascii");
		const match = /^[a-f0-9]+ blob ([0-9]+)$/.exec(header);
		const size = match && Number(match[1]);
		if (
			end < 0 ||
			!Number.isSafeInteger(size) ||
			end + 1 + size >= output.length
		) {
			throw new Error(`Missing or invalid Git blob: ${path}`);
		}
		offset = end + 1;
		files[path] = utf8.decode(output.subarray(offset, offset + size));
		offset += size + 1;
	}
	const config =
		files[configPath] === undefined ? {} : JSON.parse(files[configPath]);
	// Config changes themselves affect selection, even when a rule was removed.
	config.global = [...(config.global || []), configPath];
	return { files, config };
}

/** Read committed Git snapshots. Uncommitted files and .gitignore do not affect results. */
exports.selectGit = function selectGit({
	cwd = process.cwd(),
	base,
	head = "HEAD",
	configPath = "workspace-changes.json",
} = {}) {
	if (
		typeof configPath !== "string" ||
		!configPath ||
		configPath.startsWith("/") ||
		configPath
			.split("/")
			.some((part) => part === ".." || part === "." || !part) ||
		configPath.includes("\0")
	) {
		throw new Error("configPath must be repository-relative");
	}
	cwd = utf8
		.decode(git(cwd, ["rev-parse", "--show-toplevel"]))
		.replace(/\n$/, "");
	const headSha = revision(cwd, head);
	const current = snapshot(cwd, headSha, configPath);
	let baseSha = null;
	let previous = null;
	let changedFiles = [];
	if (base !== undefined && base !== null) {
		try {
			baseSha = revision(cwd, base);
			previous = snapshot(cwd, baseSha, configPath);
			changedFiles = utf8
				.decode(
					git(cwd, [
						"diff",
						"--name-only",
						"-z",
						"--no-renames",
						baseSha,
						headSha,
						"--",
					]),
				)
				.split("\0")
				.filter(Boolean);
		} catch {
			baseSha = null;
			previous = null;
		}
	}
	return {
		base: baseSha,
		head: headSha,
		targets: exports.select({ base: previous, head: current, changedFiles }),
	};
};
