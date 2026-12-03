import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

test("the real npm tarball installs offline and works without Rust or runtime dependencies", (t) => {
	const root = fileURLToPath(new URL("..", import.meta.url));
	mkdirSync(join(root, ".work"), { recursive: true });
	const cwd = mkdtempSync(join(root, ".work/install-"));
	t.after(() => rmSync(cwd, { recursive: true, force: true }));
	const [packed] = JSON.parse(
		execFileSync("npm", ["pack", "--json", "--pack-destination", cwd], {
			cwd: root,
			encoding: "utf8",
		}),
	);
	const files = packed.files.map((file) => file.path);
	assert.ok(files.includes("dist/workspace_changes_bg.wasm"));
	assert.ok(files.includes("dist/THIRD-PARTY-LICENSES"));
	assert.ok(
		files.every(
			(path) =>
				path.startsWith("dist/") ||
				["index.cjs", "index.d.ts", "package.json", "LICENSE"].includes(path),
		),
		files.join("\n"),
	);
	writeFileSync(join(cwd, "package.json"), '{"private":true}');
	execFileSync(
		"npm",
		[
			"install",
			"--offline",
			"--ignore-scripts",
			"--no-audit",
			"--no-fund",
			join(cwd, packed.filename),
		],
		{ cwd, stdio: "pipe" },
	);
	const { name } = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
	for (const source of [
		`const {select} = require(${JSON.stringify(name)});`,
		`import {select} from ${JSON.stringify(name)};`,
	]) {
		const code = `${source}\nconst head={files:{'package.json':'{"name":"app"}'}}; if(!select({head,changedFiles:[]}).app.deploy) throw new Error('Packaged WASM failed');`;
		execFileSync(
			"node",
			[
				"--input-type",
				source.startsWith("import") ? "module" : "commonjs",
				"-e",
				code,
			],
			{ cwd, stdio: "pipe" },
		);
	}
});
