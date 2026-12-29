import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";
import { newestVersion } from "./versions.mjs";

/** @typedef {import("./manifests.mjs").Dependency} Dependency */

const FOUND_LIFETIME = 60 * 60 * 1000;
const FAILED_LIFETIME = 2 * 60 * 1000;
const TIMEOUT = 10_000;
const MAX_ANSWER_BYTES = 32 * 1024 * 1024;
const MAX_REQUESTS = 12;
const PUBLIC_NPM_REGISTRY = "https://registry.npmjs.org";

/** @type {Map<string, { latest: Promise<string | null>, expires: number }>} */
const cache = new Map();
let runningRequests = 0;
/** @type {(() => void)[]} */
const waitingRequests = [];

/**
 * Returns the newest version, or `null` if it is unknown. Packages that the settings of a package
 * manager assign to a private server are never looked up, so that their names stay private.
 * @param {Dependency} dependency @param {string} directory @returns {Promise<string | null>}
 */
export async function latestVersion({ registry, name }, directory) {
	if (await isPrivate(registry, name, directory)) {
		return null;
	}
	const key = `${registry} ${name}`;
	const known = cache.get(key);
	if (known && known.expires > Date.now()) {
		return known.latest;
	}
	const entry = {
		expires: Infinity,
		latest: LOOKUPS[registry](name).then(
			(version) => {
				entry.expires = Date.now() + (version ? FOUND_LIFETIME : FAILED_LIFETIME);
				return version;
			},
			() => {
				entry.expires = Date.now() + FAILED_LIFETIME;
				return null;
			},
		),
	};
	cache.set(key, entry);
	return entry.latest;
}

/** The page about a package. @param {Dependency} dependency */
export function packagePage({ registry, name }) {
	switch (registry) {
		case "crates":
			return `https://crates.io/crates/${name}`;
		case "npm":
			return `https://www.npmjs.com/package/${name}`;
		case "pypi":
			return `https://pypi.org/project/${name}/`;
		case "go":
			return `https://pkg.go.dev/${name}`;
		case "git":
			return name;
	}
}

/** @type {Record<import("./manifests.mjs").Registry, (name: string) => Promise<string | null>>} */
const LOOKUPS = {
	async crates(name) {
		if (!/^[A-Za-z0-9_-]+$/.test(name)) {
			return null;
		}
		const lower = name.toLowerCase();
		const directory =
			lower.length < 3
				? `${lower.length}`
				: lower.length === 3
					? `3/${lower[0]}`
					: `${lower.slice(0, 2)}/${lower.slice(2, 4)}`;
		const index = await get(`https://index.crates.io/${directory}/${lower}`);
		const releases = index
			.split("\n")
			.filter(Boolean)
			.map((line) => JSON.parse(line));
		return newestVersion(releases.filter(({ yanked }) => !yanked).map(({ vers }) => vers));
	},

	async npm(name) {
		if (!/^(@[a-z0-9~._-]+\/)?[a-z0-9~._-]+$/i.test(name)) {
			return null;
		}
		const { version } = JSON.parse(
			await get(`${PUBLIC_NPM_REGISTRY}/${name.replace("/", "%2f")}/latest`),
		);
		return typeof version === "string" ? version : null;
	},

	async pypi(name) {
		const { info } = JSON.parse(await get(`https://pypi.org/pypi/${encodeURIComponent(name)}/json`));
		return typeof info?.version === "string" ? info.version : null;
	},

	async go(name) {
		if (!/^[A-Za-z0-9._~/-]+$/.test(name) || name.includes("..")) {
			return null;
		}
		const escaped = name.replace(/[A-Z]/g, (letter) => `!${letter.toLowerCase()}`);
		const { Version } = JSON.parse(await get(`https://proxy.golang.org/${escaped}/@latest`));
		return typeof Version === "string" ? Version : null;
	},

	async git(address) {
		const url = new URL(address);
		if (url.protocol !== "https:" || url.username || url.password) {
			return null;
		}
		const repository = `${url.origin}${url.pathname.replace(/\/$/, "").replace(/\.git$/, "")}.git`;
		const references = await get(`${repository}/info/refs?service=git-upload-pack`);
		const tags = [...references.matchAll(/ refs\/tags\/(v?\d+\.\d+(?:\.\d+)?[^\s^]*)/g)];
		const latest = newestVersion(tags.map((match) => match[1]));
		return latest?.replace(/^v/, "") ?? null;
	},
};

/** @param {string} url */
async function get(url) {
	if (runningRequests >= MAX_REQUESTS) {
		await new Promise((resolve) => waitingRequests.push(() => resolve(undefined)));
	}
	runningRequests++;
	try {
		const response = await fetch(url, {
			headers: { "User-Agent": "fly-code-dependencies" },
			signal: AbortSignal.timeout(TIMEOUT),
		});
		if (!response.ok || !response.body) {
			throw new Error(`${url} answered with ${response.status}`);
		}
		const decoder = new TextDecoder();
		let content = "";
		let size = 0;
		for await (const chunk of response.body) {
			size += chunk.length;
			if (size > MAX_ANSWER_BYTES) {
				throw new Error(`the answer of ${url} is too long`);
			}
			content += decoder.decode(chunk, { stream: true });
		}
		return content + decoder.decode();
	} finally {
		runningRequests--;
		waitingRequests.shift()?.();
	}
}

/** @param {string} registry @param {string} name @param {string} directory */
async function isPrivate(registry, name, directory) {
	if (registry === "go") {
		const { GOPRIVATE, GONOPROXY, GOPROXY } = process.env;
		const patterns = [GOPRIVATE, GONOPROXY].filter(Boolean).join(",").split(",").filter(Boolean);
		const usesPublicProxy = !GOPROXY || GOPROXY.includes("proxy.golang.org");
		return !usesPublicProxy || patterns.some((pattern) => matchesGoPattern(name, pattern.trim()));
	}
	if (registry === "npm") {
		const settings = await npmSettings(directory);
		const scope = name.startsWith("@") ? name.split("/")[0] : null;
		const address = (scope && settings.get(`${scope}:registry`)) ?? settings.get("registry");
		return address !== undefined && address.replace(/\/$/, "") !== PUBLIC_NPM_REGISTRY;
	}
	return false;
}

/** @param {string} name @param {string} pattern */
function matchesGoPattern(name, pattern) {
	const parts = pattern.split("/");
	const names = name.split("/");
	return (
		names.length >= parts.length &&
		parts.every((part, index) => {
			const expression = part
				.replace(/[.+^${}()|[\]\\]/g, "\\$&")
				.replaceAll("*", ".*")
				.replaceAll("?", ".");
			return new RegExp(`^${expression}$`).test(names[index]);
		})
	);
}

/** Reads the `.npmrc` files that apply to a directory. The closest one wins. */
async function npmSettings(/** @type {string} */ directory) {
	const files = [path.join(homedir(), ".npmrc")];
	const parents = [];
	for (let current = directory; ; current = path.dirname(current)) {
		parents.unshift(path.join(current, ".npmrc"));
		if (current === path.dirname(current)) {
			break;
		}
	}
	/** @type {Map<string, string>} */
	const settings = new Map();
	const environment = process.env.npm_config_registry ?? process.env.NPM_CONFIG_REGISTRY;
	for (const file of [...files, ...parents]) {
		const content = await readFile(file, "utf8").catch(() => "");
		for (const line of content.split("\n")) {
			const match = /^\s*((?:@[^:\s]+:)?registry)\s*=\s*"?([^\s"]+)"?\s*$/.exec(line);
			if (match) {
				settings.set(match[1], match[2]);
			}
		}
	}
	if (environment) {
		settings.set("registry", environment);
	}
	return settings;
}

