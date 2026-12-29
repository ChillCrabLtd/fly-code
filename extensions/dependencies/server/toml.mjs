/**
 * @typedef {{ path: string[], value: string, start: number, end: number }} TomlString A string
 *   with the keys that lead to it. The offsets are those of the text between the quotes.
 */

/**
 * Finds every string of a TOML file. It goes on after mistakes, because the file is being edited.
 * Elements of an array have the path of the array.
 * @param {string} text @returns {TomlString[]}
 */
export function tomlStrings(text) {
	/** @type {TomlString[]} */
	const strings = [];
	let table = /** @type {string[]} */ ([]);
	let position = 0;

	const skipSpace = (acrossLines = false) => {
		while (position < text.length) {
			const character = text[position];
			if (character === "#") {
				while (position < text.length && text[position] !== "\n") {
					position++;
				}
			} else if (character === " " || character === "\t" || character === "\r") {
				position++;
			} else if (character === "\n" && acrossLines) {
				position++;
			} else {
				return;
			}
		}
	};
	const skipLine = () => {
		const end = text.indexOf("\n", position);
		position = end < 0 ? text.length : end + 1;
	};

	const readString = () => {
		const quote = text[position];
		const isLong = text.startsWith(quote.repeat(3), position);
		const delimiter = isLong ? quote.repeat(3) : quote;
		const start = position + delimiter.length;
		let end = start;
		while (end < text.length && !text.startsWith(delimiter, end)) {
			if (text[end] === "\n" && !isLong) {
				break;
			}
			end += text[end] === "\\" && quote === '"' ? 2 : 1;
		}
		end = Math.min(end, text.length);
		position = text.startsWith(delimiter, end) ? end + delimiter.length : end;
		return { value: text.slice(start, end), start, end };
	};

	const readKey = () => {
		/** @type {string[]} */
		const keys = [];
		for (;;) {
			skipSpace();
			if (text[position] === '"' || text[position] === "'") {
				keys.push(readString().value);
			} else {
				const match = /[A-Za-z0-9_-]+/y;
				match.lastIndex = position;
				const found = match.exec(text);
				if (!found) {
					return null;
				}
				keys.push(found[0]);
				position = match.lastIndex;
			}
			skipSpace();
			if (text[position] !== ".") {
				return keys;
			}
			position++;
		}
	};

	/** @param {string[]} path */
	const readValue = (path) => {
		skipSpace();
		const character = text[position];
		if (character === '"' || character === "'") {
			strings.push({ path, ...readString() });
		} else if (character === "[") {
			position++;
			for (;;) {
				skipSpace(true);
				if (position >= text.length) {
					return;
				}
				if (text[position] === "]") {
					position++;
					return;
				}
				const before = position;
				if (text[position] === ",") {
					position++;
				} else {
					readValue(path);
				}
				if (position === before) {
					return;
				}
			}
		} else if (character === "{") {
			position++;
			for (;;) {
				skipSpace(true);
				if (text[position] === ",") {
					position++;
					continue;
				}
				if (text[position] === "}") {
					position++;
					return;
				}
				const keys = readKey();
				if (!keys || text[position] !== "=") {
					return;
				}
				position++;
				readValue([...path, ...keys]);
			}
		} else {
			while (position < text.length && !/[\s,\]}#]/.test(text[position])) {
				position++;
			}
		}
	};

	while (position < text.length) {
		skipSpace(true);
		if (position >= text.length) {
			break;
		}
		if (text[position] === "[") {
			position += text[position + 1] === "[" ? 2 : 1;
			table = readKey() ?? ["?"];
			skipLine();
			continue;
		}
		const keys = readKey();
		if (keys && text[position] === "=") {
			position++;
			readValue([...table, ...keys]);
		}
		skipLine();
	}
	return strings;
}
