/**
 * Finds every string value of a JSON file, with or without comments, together with the keys that
 * lead to it. It goes on after mistakes, because the file is being edited.
 * @param {string} text
 * @returns {import("./toml.mjs").TomlString[]}
 */
export function jsonStrings(text) {
	/** @type {import("./toml.mjs").TomlString[]} */
	const strings = [];
	/** @type {{ isObject: boolean, key: string | null }[]} */
	const levels = [];
	const token = /\/\/[^\n]*|\/\*[^]*?(?:\*\/|$)|"((?:[^"\\\n]|\\.)*)"?|[{}[\],:]/g;
	let isValue = false;
	for (let match = token.exec(text); match; match = token.exec(text)) {
		const level = levels.at(-1);
		switch (match[0][0]) {
			case "{":
			case "[":
				levels.push({ isObject: match[0] === "{", key: null });
				isValue = false;
				break;
			case "}":
			case "]":
				levels.pop();
				isValue = false;
				break;
			case ":":
				isValue = true;
				break;
			case ",":
				isValue = false;
				break;
			case '"':
				if (level?.isObject && !isValue) {
					level.key = match[1];
				} else {
					const path = levels.flatMap(({ key }) => (key === null ? [] : [key]));
					const start = match.index + 1;
					strings.push({ path, value: match[1], start, end: start + match[1].length });
				}
				break;
		}
	}
	return strings;
}
