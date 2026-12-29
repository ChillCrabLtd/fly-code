/**
 * @typedef {{ parts: number[], prerelease: string, count: number }} Version
 * @typedef {{ operator: string, version: Version, start: number, end: number }} Comparator
 */

const VERSION = /^v?(\d+)(?:\.(\d+))?(?:\.(\d+))?(?:\.\d+)*(?:[-.]?((?:[a-zA-Z][0-9A-Za-z.-]*)|(?:(?<=-)[0-9A-Za-z.-]+)))?(?:\+[0-9A-Za-z.-]+)?$/;

/** @param {string} text @returns {Version | null} */
export function parseVersion(text) {
	const match = VERSION.exec(text.trim().replace(/\.post\d+$/, ""));
	if (!match || /(^|\.)x(\.|$)/i.test(text)) {
		return null;
	}
	const numbers = [match[1], match[2], match[3]].filter((part) => part !== undefined).map(Number);
	return {
		parts: [numbers[0], numbers[1] ?? 0, numbers[2] ?? 0],
		prerelease: match[4] ?? "",
		count: numbers.length,
	};
}

/** @param {Version} a @param {Version} b */
export function compareVersions(a, b) {
	for (let index = 0; index < 3; index++) {
		if (a.parts[index] !== b.parts[index]) {
			return a.parts[index] - b.parts[index];
		}
	}
	if (a.prerelease === b.prerelease) {
		return 0;
	}
	if (!a.prerelease || !b.prerelease) {
		return a.prerelease ? -1 : 1;
	}
	return comparePrereleases(a.prerelease.split("."), b.prerelease.split("."));
}

/** @param {string[]} a @param {string[]} b */
function comparePrereleases(a, b) {
	for (let index = 0; index < Math.max(a.length, b.length); index++) {
		const [left, right] = [a[index], b[index]];
		if (left === undefined || right === undefined) {
			return left === undefined ? -1 : 1;
		}
		if (left === right) {
			continue;
		}
		const [leftNumber, rightNumber] = [/^\d+$/.test(left), /^\d+$/.test(right)];
		if (leftNumber && rightNumber) {
			return Number(left) - Number(right);
		}
		if (leftNumber !== rightNumber) {
			return leftNumber ? -1 : 1;
		}
		return left < right ? -1 : 1;
	}
	return 0;
}

/** Returns the newest version, and a prerelease only if there is nothing else. @param {string[]} versions */
export function newestVersion(versions) {
	/** @type {{ text: string, version: Version } | null} */
	let best = null;
	for (const text of versions) {
		const version = parseVersion(text);
		if (!version) {
			continue;
		}
		const isBetter =
			!best ||
			(!version.prerelease && best.version.prerelease !== "") ||
			(!version.prerelease === !best.version.prerelease &&
				compareVersions(version, best.version) > 0);
		if (isBetter) {
			best = { text, version };
		}
	}
	return best?.text ?? null;
}

/** Whether going from one version to the other can break something, by the rules of SemVer. */
export function isBreaking(/** @type {Version} */ from, /** @type {Version} */ to) {
	const significant = from.parts[0] > 0 ? 0 : from.parts[1] > 0 || from.count === 2 ? 1 : 2;
	return from.parts.slice(0, significant + 1).some((part, index) => part !== to.parts[index]);
}

/**
 * Reads a requirement such as `^1.2`, `>=1.0, <2` or `~=3.1`. Returns `null` for what does not
 * name versions in a way that can be compared, such as `*`, `latest` or `1.x || 2.x`.
 * @param {string} text @returns {Comparator[] | null}
 */
export function parseRequirement(text) {
	const comparators = [];
	const pattern = /\s*(,?)\s*(\^|~=|~>|~|===|==|>=|<=|!=|=|>|<)?\s*([^\s,<>=!~^]+)/y;
	let position = 0;
	while (position < text.trimEnd().length) {
		pattern.lastIndex = position;
		const match = pattern.exec(text);
		const version = match && parseVersion(match[3]);
		if (!match || !version) {
			return null;
		}
		position = pattern.lastIndex;
		comparators.push({
			operator: match[2] ?? "",
			version,
			start: position - match[3].length,
			end: position,
		});
	}
	return comparators.length > 0 ? comparators : null;
}

/**
 * Compares a requirement with the newest version.
 * @param {string} text @param {string} latestText
 * @returns {{ isOutdated: boolean, isBreaking: boolean, edit: { start: number, end: number, text: string } | null } | null}
 */
export function checkRequirement(text, latestText) {
	const comparators = parseRequirement(text);
	const latest = parseVersion(latestText);
	if (!comparators || !latest) {
		return null;
	}
	const [first] = comparators;
	if (comparators.length > 1 || ["<", "<=", ">", "!=", ">="].includes(first.operator)) {
		const isOutdated = comparators.some(
			({ operator, version }) =>
				(operator === "<" && compareVersions(latest, version) >= 0) ||
				(operator === "<=" && compareVersions(latest, version) > 0) ||
				(["=", "==", "==="].includes(operator) && compareVersions(latest, version) > 0),
		);
		return { isOutdated, isBreaking: isOutdated, edit: null };
	}

	const { version, start, end } = first;
	const shortened = { ...latest, parts: latest.parts.map((part, i) => (i < version.count ? part : 0)) };
	if (compareVersions(shortened, version) <= 0) {
		return { isOutdated: false, isBreaking: false, edit: null };
	}
	const written = text.slice(start, end);
	const plainLatest = latestText.replace(/^v/, "");
	const newText =
		version.count < 3 && !latest.prerelease && !version.prerelease
			? latest.parts.slice(0, version.count).join(".")
			: plainLatest.replace(/\+(?!incompatible).*$/, "");
	return {
		isOutdated: true,
		isBreaking: isBreaking(version, latest),
		edit: { start, end, text: (written.startsWith("v") ? "v" : "") + newText },
	};
}
