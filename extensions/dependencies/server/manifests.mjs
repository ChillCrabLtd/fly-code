import { jsonStrings } from "./json.mjs";
import { tomlStrings } from "./toml.mjs";

/**
 * @typedef {"crates" | "npm" | "pypi" | "go" | "git"} Registry
 * @typedef {{ registry: Registry, name: string, requirement: string, start: number, end: number }} Dependency
 *   The offsets are those of the requirement in the file.
 */

const NPM_SECTIONS = ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"];
const CARGO_SECTIONS = ["dependencies", "dev-dependencies", "build-dependencies"];
const PYTHON_REQUIREMENT =
	/^\s*([A-Za-z0-9][A-Za-z0-9._-]*)\s*(?:\[[^\]]*\])?\s*\(?\s*((?:~=|===?|!=|<=?|>=?)[^;)]*)/;

/** Returns what reads the dependencies of a file, or `null` if it is not such a file. */
export function manifestReader(/** @type {string} */ path) {
	switch (path.split(/[\\/]/).at(-1)) {
		case "Cargo.toml":
			return cargoDependencies;
		case "package.json":
			return npmDependencies;
		case "pyproject.toml":
			return pythonDependencies;
		case "go.mod":
			return goDependencies;
		case "Package.swift":
			return swiftDependencies;
		default:
			return null;
	}
}

/** @param {string} text @returns {Dependency[]} */
function cargoDependencies(text) {
	/** @type {Map<string, Map<string, import("./toml.mjs").TomlString>>} */
	const entries = new Map();
	for (const string of tomlStrings(text)) {
		const { path } = string;
		const isTarget = path[0] === "target";
		const section = isTarget ? 2 : path[0] === "workspace" ? 1 : 0;
		if (!CARGO_SECTIONS.includes(path[section])) {
			continue;
		}
		const [name, field = "version", ...rest] = path.slice(section + 1);
		if (name === undefined || rest.length > 0) {
			continue;
		}
		const key = JSON.stringify(path.slice(0, section + 2));
		const fields = entries.get(key) ?? new Map([["name", { ...string, value: name }]]);
		fields.set(field, string);
		entries.set(key, fields);
	}
	return [...entries.values()].flatMap((fields) => {
		const version = fields.get("version");
		if (!version || fields.has("registry") || fields.has("registry-index")) {
			return [];
		}
		const name = (fields.get("package") ?? fields.get("name"))?.value ?? "";
		return [{ registry: "crates", name, requirement: version.value, ...range(version) }];
	});
}

/** @param {string} text @returns {Dependency[]} */
function npmDependencies(text) {
	return jsonStrings(text).flatMap((string) => {
		const [section, name, ...rest] = string.path;
		const isDependency = NPM_SECTIONS.includes(section) && name !== undefined && rest.length === 0;
		if (!isDependency || /[:/]/.test(string.value)) {
			return [];
		}
		return [{ registry: "npm", name, requirement: string.value, ...range(string) }];
	});
}

/** @param {string} text @returns {Dependency[]} */
function pythonDependencies(text) {
	const strings = tomlStrings(text);
	const sources = new Set(
		strings
			.filter(({ path }) => path.slice(0, 3).join(".") === "tool.uv.sources")
			.map(({ path }) => normalizePythonName(path[3] ?? "")),
	);
	const poetrySources = new Set(
		strings.filter(({ path }) => path.at(-1) === "source").map(({ path }) => path.slice(0, -1).join("\n")),
	);
	return strings.flatMap((string) => {
		const { path, value } = string;
		const joined = path.join(".");
		const isList =
			joined === "project.dependencies" ||
			joined === "build-system.requires" ||
			joined === "tool.uv.dev-dependencies" ||
			(path[0] === "project" && path[1] === "optional-dependencies" && path.length === 3) ||
			(path[0] === "dependency-groups" && path.length === 2);
		if (isList) {
			const match = PYTHON_REQUIREMENT.exec(value);
			if (!match || sources.has(normalizePythonName(match[1]))) {
				return [];
			}
			const requirement = match[2].trimEnd();
			const start = string.start + match[0].length - match[2].length;
			return [
				{
					registry: "pypi",
					name: normalizePythonName(match[1]),
					requirement,
					start,
					end: start + requirement.length,
				},
			];
		}

		if (path[0] !== "tool" || path[1] !== "poetry") {
			return [];
		}
		const section = path[2] === "group" ? 4 : 2;
		if (!["dependencies", "dev-dependencies"].includes(path[section])) {
			return [];
		}
		const [name, field = "version", ...rest] = path.slice(section + 1);
		const isVersion = name !== undefined && field === "version" && rest.length === 0;
		const hasSource = poetrySources.has(path.slice(0, section + 2).join("\n"));
		if (!isVersion || name === "python" || hasSource) {
			return [];
		}
		return [
			{ registry: "pypi", name: normalizePythonName(name), requirement: value, ...range(string) },
		];
	});
}

/** @param {string} text @returns {Dependency[]} */
function goDependencies(text) {
	/** @type {Dependency[]} */
	const dependencies = [];
	const line = /^([ \t]*)(?:(require|replace|exclude|retract)\b[ \t]*(\()?[ \t]*)?([^\n]*)$/gm;
	let block = "";
	for (const match of text.matchAll(line)) {
		const [whole, , directive, opens, rest] = match;
		if (opens) {
			block = directive;
			continue;
		}
		if (/^\s*\)/.test(whole)) {
			block = "";
			continue;
		}
		const module = /^("?)([^\s"]+)\1[ \t]+(v[^\s/]+)[ \t]*(\/\/.*)?$/.exec(rest.trimEnd());
		if ((directive ?? block) !== "require" || !module || module[4]?.includes("indirect")) {
			continue;
		}
		const start = match.index + whole.length - rest.length + rest.indexOf(module[3], module[2].length);
		dependencies.push({
			registry: "go",
			name: module[2],
			requirement: module[3],
			start,
			end: start + module[3].length,
		});
	}
	return dependencies;
}

/** @param {string} text @returns {Dependency[]} */
function swiftDependencies(text) {
	const code = text.replace(/(?<!:)\/\/[^\n]*/g, (comment) => " ".repeat(comment.length));
	const dependency =
		/\.package\s*\(\s*(?:name\s*:\s*"[^"]*"\s*,\s*)?url\s*:\s*"(https:\/\/[^"\s]+)"\s*,\s*(?:\.\s*(?:upToNextMajor|upToNextMinor|exact)\s*\(\s*)?(?:(?:from|exact)\s*:\s*)?"([^"]+)"(\s*\.\.[.<])?/g;
	return [...code.matchAll(dependency)].flatMap((match) => {
		const [whole, url, version, isRange] = match;
		if (isRange) {
			return [];
		}
		const start = match.index + whole.lastIndexOf(version);
		return [
			{ registry: "git", name: url, requirement: version, start, end: start + version.length },
		];
	});
}

/** @param {{ start: number, end: number }} string */
function range({ start, end }) {
	return { start, end };
}

/** @param {string} name */
function normalizePythonName(name) {
	return name.toLowerCase().replace(/[-_.]+/g, "-");
}
