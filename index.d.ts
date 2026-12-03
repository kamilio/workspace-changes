/** Matching uses POSIX paths, *, **, ?, character classes, braces and ! exclusions.
 * Exclusions win regardless of order. Unsupported extglobs throw instead of skipping work.
 * Unknown package.json fields are ignored. Dependency ranges are intentionally conservative:
 * a dependency sharing a workspace name participates even if semver would resolve externally.
 */
export interface Rule {
	workspace: string;
	deploy?: string[];
	checks?: string[];
}
export interface Config {
	/** Extra repository-wide inputs, in addition to package-manager manifests and lockfiles. */
	global?: string[];
	/** Defaults to one target per workspace; unnamed/duplicate names use ./directory.
	 * A custom rule referencing a duplicated name includes all matching packages.
	 */
	targets?: Record<string, Rule>;
}
export interface Snapshot {
	/** Committed UTF-8 contents, keyed by repository-relative path. Include package.json files,
	 * pnpm-workspace.yaml, .yarnrc.yml and lerna.json. Include local file/portal dependency
	 * manifests too. Unrelated manifests outside selected workspaces are not parsed.
	 */
	files: Record<string, string>;
	config?: Config;
}
export interface Decision {
	checks: boolean;
	deploy: boolean;
	reasons: string[];
}
/** Evaluate both revisions, including deleted packages and removed dependency edges.
 * Missing/unreadable base or unresolved local dependencies conservatively select targets.
 * Invalid current data throws. changes must include both sides of every rename.
 * Results and reasons are sorted for reproducibility.
 * Unknown dependency protocols conservatively select their consumers. Catalogs imported
 * from external config files are conservative when their values are not available.
 */
export function select(input: {
	head: Snapshot;
	base?: Snapshot | null;
	changedFiles: string[];
}): Record<string, Decision>;
/** Git adapter for Node and Bun. Requires git on PATH. Reads committed files only.
 * Reads optional workspace-changes.json at each revision using the Config schema.
 * No network requests or history fetches are performed; missing history selects all.
 * Invoke with the last successful build SHA as base to include coalesced pushes.
 *
 * @example
 * const result = selectGit({ cwd: '/path/to/repo', base: 'last-successful-sha' });
 * const affected = Object.entries(result.targets).filter(([, decision]) => decision.deploy);
 */
export function selectGit(options?: {
	cwd?: string;
	base?: string | null;
	head?: string;
	configPath?: string;
}): {
	base: string | null;
	head: string;
	targets: Record<string, Decision>;
};
