import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
	mkdirSync,
	mkdtempSync,
	renameSync,
	rmSync,
	writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { select, selectGit } from "../index.cjs";

const root = fileURLToPath(new URL("..", import.meta.url));
const snapshot = {
	files: {
		"package.json": JSON.stringify({ workspaces: ["packages/*"] }),
		"packages/app/package.json": JSON.stringify({
			name: "app",
			dependencies: { core: "workspace:*" },
		}),
		"packages/core/package.json": JSON.stringify({ name: "core" }),
		"packages/other/package.json": JSON.stringify({ name: "other" }),
	},
};

function repository(t) {
	mkdirSync(join(root, ".work"), { recursive: true });
	const directory = mkdtempSync(join(root, ".work/git-"));
	const cwd = join(directory, "repository with trailing space ");
	mkdirSync(cwd);
	t.after(() => rmSync(directory, { recursive: true, force: true }));
	const git = (...args) =>
		execFileSync("git", args, {
			cwd,
			encoding: "utf8",
			stdio: ["ignore", "pipe", "pipe"],
		}).trim();
	const write = (path, value) => {
		mkdirSync(dirname(join(cwd, path)), { recursive: true });
		writeFileSync(
			join(cwd, path),
			typeof value === "string" ? value : JSON.stringify(value),
		);
	};
	const commit = () => {
		git("add", ".");
		git(
			"-c",
			"user.name=Test",
			"-c",
			"user.email=test@example.invalid",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"--no-verify",
			"-qm",
			"test",
		);
		return git("rev-parse", "HEAD");
	};
	git("init", "-q");
	for (const [path, value] of Object.entries(snapshot.files))
		write(path, value);
	return { cwd, git, write, commit, base: commit() };
}

test("ESM and CommonJS call the packaged WASM and throw normal errors", () => {
	const cjs = createRequire(import.meta.url)("../index.cjs");
	assert.equal(cjs.select, select);
	const result = select({
		head: snapshot,
		base: snapshot,
		changedFiles: ["packages/core/index.ts"],
	});
	assert.deepEqual(Object.keys(result), ["app", "core", "other"]);
	assert.deepEqual(result.app, {
		checks: true,
		deploy: true,
		reasons: ["packages/core/index.ts"],
	});
	assert.equal(result.other.deploy, false);
	assert.throws(
		() => select({ head: snapshot, changedFiles: [], typo: true }),
		Error,
	);
	assert.throws(
		() => select({ head: { files: {} }, changedFiles: [] }),
		/package.json/,
	);
});

test("package and target names do not collide with JavaScript object prototypes", () => {
	const head = {
		files: { "package.json": JSON.stringify({ workspaces: ["packages/*"] }) },
	};
	for (const name of ["__proto__", "constructor", "toString"])
		head.files[`packages/${name}/package.json`] = JSON.stringify({ name });
	const result = select({
		head,
		base: head,
		changedFiles: ["packages/__proto__/src.ts"],
	});
	assert.equal(Object.hasOwn(result, "__proto__"), true);
	assert.equal(
		Object.getOwnPropertyDescriptor(result, "__proto__").value.deploy,
		true,
	);
	assert.equal(result.constructor.deploy, false);
	assert.equal({}.deploy, undefined);
});

test("Git reads committed blobs, including Unicode, newlines and leading dash filenames", (t) => {
	const repo = repository(t);
	const path = "packages/core/--世界\nwith space.ts";
	repo.write(path, "changed");
	const head = repo.commit();
	repo.write("packages/app/package.json", "invalid uncommitted json");
	const result = selectGit({
		cwd: join(repo.cwd, "packages/app"),
		base: repo.base,
		head,
	});
	assert.equal(result.head, head);
	assert.deepEqual(result.targets.app.reasons, [path]);
	assert.equal(result.targets.other.deploy, false);
});

test("Git reports both sides of renames and removed workspace dependencies", (t) => {
	const repo = repository(t);
	repo.write("packages/core/source.ts", "same content");
	const base = repo.commit();
	renameSync(
		join(repo.cwd, "packages/core/source.ts"),
		join(repo.cwd, "packages/other/source.ts"),
	);
	repo.write("packages/app/package.json", { name: "app" });
	rmSync(join(repo.cwd, "packages/core/package.json"));
	repo.commit();
	const { targets } = selectGit({ cwd: repo.cwd, base });
	for (const name of ["app", "core", "other"])
		assert.equal(targets[name].deploy, true);
	assert.ok(targets.app.reasons.includes("packages/core/source.ts"));
});

test("Git compares all commits since the checkpoint and over 300 changed files", (t) => {
	const repo = repository(t);
	repo.write("packages/core/first.ts", "relevant coalesced push");
	repo.commit();
	for (let i = 0; i < 650; i++) repo.write(`unrelated/${i}`, "x");
	repo.commit();
	const { targets } = selectGit({ cwd: repo.cwd, base: repo.base });
	assert.equal(targets.app.deploy, true);
	assert.equal(targets.other.deploy, false);
});

test("missing history selects all; invalid head and unsafe config paths fail", (t) => {
	const repo = repository(t);
	for (const base of [undefined, "missing-ref", "--help"]) {
		const result = selectGit({ cwd: repo.cwd, base });
		assert.equal(result.base, null);
		assert.ok(Object.values(result.targets).every((target) => target.deploy));
	}
	assert.throws(
		() => selectGit({ cwd: repo.cwd, head: "--help" }),
		/git rev-parse failed/,
	);
	assert.throws(
		() => selectGit({ cwd: repo.cwd, configPath: "../config" }),
		/repository-relative/,
	);
	repo.write("packages/app/package.json", "invalid");
	repo.commit();
	assert.throws(
		() => selectGit({ cwd: repo.cwd, base: repo.base }),
		/Invalid packages\/app/,
	);
});

test("shallow clones and malformed old configuration do not silently skip builds", (t) => {
	const repo = repository(t);
	repo.write("workspace-changes.json", "{invalid json");
	const bad = repo.commit();
	repo.write("workspace-changes.json", {});
	repo.commit();
	assert.ok(
		Object.values(selectGit({ cwd: repo.cwd, base: bad }).targets).every(
			(target) => target.deploy,
		),
	);
	const shallow = join(dirname(repo.cwd), "shallow");
	execFileSync("git", [
		"clone",
		"-q",
		"--depth=1",
		pathToFileURL(repo.cwd).href,
		shallow,
	]);
	assert.ok(
		Object.values(selectGit({ cwd: shallow, base: repo.base }).targets).every(
			(target) => target.deploy,
		),
	);
});

test("configuration applies checks-only rules and removed inputs from the base", (t) => {
	const repo = repository(t);
	repo.write("workspace-changes.json", {
		global: ["old/**"],
		targets: { release: { workspace: "app", checks: ["infra/**"] } },
	});
	const base = repo.commit();
	repo.write("infra/file.tf", "changed");
	repo.commit();
	assert.deepEqual(selectGit({ cwd: repo.cwd, base }).targets.release, {
		checks: true,
		deploy: false,
		reasons: ["infra/file.tf"],
	});
	repo.write("workspace-changes.json", {
		targets: { release: { workspace: "app" } },
	});
	repo.commit();
	assert.equal(selectGit({ cwd: repo.cwd, base }).targets.release.deploy, true);
});

test("deep dependency chains avoid recursive stack exhaustion", () => {
	const head = {
		files: { "package.json": '{"workspaces":["packages/*"]}' },
		config: { targets: { first: { workspace: "p0" } } },
	};
	for (let i = 0; i < 3000; i++)
		head.files[`packages/p${i}/package.json`] = JSON.stringify({
			name: `p${i}`,
			dependencies: i < 2999 ? { [`p${i + 1}`]: "*" } : {},
		});
	assert.equal(
		select({ head, base: head, changedFiles: ["packages/p2999/index.ts"] })
			.first.deploy,
		true,
	);
});
