import path from "node:path";
import { fileURLToPath } from "node:url";
import { manifestReader } from "./manifests.mjs";
import { latestVersion, packagePage } from "./registries.mjs";
import { checkRequirement } from "./versions.mjs";

/**
 * @typedef {import("./manifests.mjs").Dependency} Dependency
 * @typedef {{ text: string, version: number, lineStarts: number[], directory: string, isReported: boolean, read: (text: string) => Dependency[] }} Document
 * @typedef {{ dependency: Dependency, latest: string, check: NonNullable<ReturnType<typeof checkRequirement>> }} Status
 */

/** How long hints wait for the network before the known ones are shown without the others. */
const PATIENCE = 1500;
/** Files that also get diagnostics, as hints are usually off for their language. */
const REPORTED_FILES = ["Package.swift"];
const INFORMATION = 3;
const METHOD_NOT_FOUND = -32601;
const INTERNAL_ERROR = -32603;

/** @type {Map<string, Document>} */
const documents = new Map();
let canRefreshHints = false;
let nextRequestId = 1;
let hasShutDown = false;

/** @type {Record<string, (params: any) => unknown>} */
const handlers = {
	initialize(params) {
		canRefreshHints = params.capabilities?.workspace?.inlayHint?.refreshSupport === true;
		return {
			serverInfo: { name: "Dependencies" },
			capabilities: {
				textDocumentSync: { openClose: true, change: 1 },
				inlayHintProvider: true,
				codeActionProvider: { codeActionKinds: ["quickfix"] },
			},
		};
	},
	shutdown() {
		hasShutDown = true;
		return null;
	},
	exit() {
		process.exit(hasShutDown ? 0 : 1);
	},
	"textDocument/didOpen"({ textDocument }) {
		openDocument(textDocument.uri, textDocument.text, textDocument.version);
	},
	"textDocument/didChange"({ textDocument, contentChanges }) {
		const change = contentChanges.at(-1);
		if (change && documents.has(textDocument.uri)) {
			openDocument(textDocument.uri, change.text, textDocument.version);
		}
	},
	"textDocument/didClose"({ textDocument }) {
		const document = documents.get(textDocument.uri);
		documents.delete(textDocument.uri);
		if (document?.isReported) {
			sendDiagnostics(textDocument.uri, []);
		}
	},
	"textDocument/inlayHint": inlayHints,
	"textDocument/codeAction": codeActions,
};

/** @param {string} uri @param {string} text @param {number} version */
function openDocument(uri, text, version) {
	if (!uri.startsWith("file:")) {
		return;
	}
	const file = fileURLToPath(uri);
	const read = manifestReader(file);
	if (!read) {
		return;
	}
	const lineStarts = [0];
	for (let index = text.indexOf("\n"); index >= 0; index = text.indexOf("\n", index + 1)) {
		lineStarts.push(index + 1);
	}
	const isReported = REPORTED_FILES.includes(path.basename(file));
	const document = { text, version, lineStarts, directory: path.dirname(file), isReported, read };
	documents.set(uri, document);
	if (isReported) {
		void report(uri, document);
	}
}

/** @param {string} uri @param {Document} document */
async function report(uri, document) {
	const statuses = await statusesOf(document, document.read(document.text));
	if (documents.get(uri) !== document) {
		return;
	}
	const diagnostics = statuses
		.filter(({ check }) => check.isOutdated)
		.map(({ dependency, latest }) => ({
			range: {
				start: positionAt(document, dependency.start),
				end: positionAt(document, dependency.end),
			},
			severity: INFORMATION,
			source: "Dependencies",
			message: `${shortName(dependency)} ${latest} is available.`,
		}));
	sendDiagnostics(uri, diagnostics);
}

/** @param {string} uri @param {object[]} diagnostics */
function sendDiagnostics(uri, diagnostics) {
	send({ method: "textDocument/publishDiagnostics", params: { uri, diagnostics } });
}

/** @param {any} params */
async function inlayHints({ textDocument, range }) {
	const document = documents.get(textDocument.uri);
	if (!document) {
		return [];
	}
	const dependencies = dependenciesIn(document, range);
	/** @type {(Status | null)[]} */
	const statuses = dependencies.map(() => null);
	const all = Promise.all(
		dependencies.map(async (dependency, index) => {
			statuses[index] = await status(document, dependency);
		}),
	);
	const isComplete = await Promise.race([
		all.then(() => true),
		new Promise((resolve) => setTimeout(() => resolve(false), PATIENCE).unref()),
	]);
	if (!isComplete && canRefreshHints) {
		void all.then(() => {
			send({ id: nextRequestId++, method: "workspace/inlayHint/refresh" });
		});
	}
	return statuses.flatMap((found) => (found ? [inlayHint(document, found)] : []));
}

/** @param {Document} document @param {Status} status */
function inlayHint(document, { dependency, latest, check }) {
	const line = positionAt(document, dependency.end).line;
	const lineEnd = (document.lineStarts[line + 1] ?? document.text.length + 1) - 1;
	const isAlone = dependencyCount(document, line) === 1;
	const rest = document.text.slice(dependency.end, lineEnd).trimEnd();
	const offset = isAlone ? dependency.end + rest.length : dependency.end + quoteLength(rest);
	const state = check.isOutdated
		? `${latest} is available${check.isBreaking ? ", which can need changes in your code" : ""}.`
		: `Up to date. The newest version is ${latest}.`;
	return {
		position: positionAt(document, offset),
		label: check.isOutdated ? `→ ${latest}` : "✓",
		paddingLeft: true,
		tooltip: { kind: "markdown", value: `${state}\n\n${packagePage(dependency)}` },
	};
}

/** @param {any} params */
async function codeActions({ textDocument, range, context }) {
	const document = documents.get(textDocument.uri);
	const isWanted = !context?.only || context.only.some((/** @type {string} */ kind) => kind === "quickfix");
	if (!document || !isWanted) {
		return [];
	}
	const here = dependenciesIn(document, range);
	if (here.length === 0) {
		return [];
	}
	const everywhere = await statusesOf(document, document.read(document.text));
	const outdated = everywhere.filter(({ check }) => check.edit);
	const actions = outdated
		.filter(({ dependency }) => here.some(({ start }) => start === dependency.start))
		.map((found) => ({
			title: `Update ${shortName(found.dependency)} to ${found.check.edit?.text}${found.check.isBreaking ? " (breaking)" : ""}`,
			kind: "quickfix",
			isPreferred: !found.check.isBreaking,
			edit: workspaceEdit(textDocument.uri, document, [found]),
		}));
	const compatible = outdated.filter(({ check }) => !check.isBreaking);
	if (compatible.length > 1) {
		actions.push({
			title: `Update ${compatible.length} dependencies to compatible versions`,
			kind: "quickfix",
			isPreferred: false,
			edit: workspaceEdit(textDocument.uri, document, compatible),
		});
	}
	return actions;
}

/** @param {string} uri @param {Document} document @param {Status[]} statuses */
function workspaceEdit(uri, document, statuses) {
	const edits = statuses.flatMap(({ dependency, check: { edit } }) =>
		edit
			? [
					{
						range: {
							start: positionAt(document, dependency.start + edit.start),
							end: positionAt(document, dependency.start + edit.end),
						},
						newText: edit.text,
					},
				]
			: [],
	);
	return { changes: { [uri]: edits } };
}

/** @param {Document} document @param {Dependency[]} dependencies @returns {Promise<Status[]>} */
async function statusesOf(document, dependencies) {
	const found = await Promise.all(dependencies.map((dependency) => status(document, dependency)));
	return found.filter((status) => status !== null);
}

/** @param {Document} document @param {Dependency} dependency @returns {Promise<Status | null>} */
async function status(document, dependency) {
	const latest = await latestVersion(dependency, document.directory);
	const check = latest && checkRequirement(dependency.requirement, latest);
	return latest && check ? { dependency, latest, check } : null;
}

/** @param {Document} document @param {any} range */
function dependenciesIn(document, range) {
	return document.read(document.text).filter(({ start }) => {
		const { line } = positionAt(document, start);
		return line >= range.start.line && line <= range.end.line;
	});
}

/** @param {Document} document @param {number} line */
function dependencyCount(document, line) {
	return document.read(document.text).filter(({ start }) => positionAt(document, start).line === line)
		.length;
}

/** @param {string} rest */
function quoteLength(rest) {
	return /^["']/.test(rest) ? 1 : 0;
}

/** @param {Dependency} dependency */
function shortName({ registry, name }) {
	return registry === "git" || registry === "go"
		? name.replace(/\/v\d+$/, "").replace(/(\.git)?\/?$/, "").split("/").at(-1)
		: name;
}

/** @param {Document} document @param {number} offset */
function positionAt({ lineStarts }, offset) {
	let low = 0;
	let high = lineStarts.length - 1;
	while (low < high) {
		const middle = Math.ceil((low + high) / 2);
		if (lineStarts[middle] <= offset) {
			low = middle;
		} else {
			high = middle - 1;
		}
	}
	return { line: low, character: offset - lineStarts[low] };
}

/** @param {object} message */
function send(message) {
	const content = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...message }));
	process.stdout.write(`Content-Length: ${content.length}\r\n\r\n`);
	process.stdout.write(content);
}

/** @param {any} message */
async function receive({ id, method, params }) {
	if (method === undefined) {
		return;
	}
	const handler = Object.hasOwn(handlers, method) ? handlers[method] : undefined;
	if (!handler) {
		if (id !== undefined) {
			send({ id, error: { code: METHOD_NOT_FOUND, message: `${method} is not supported` } });
		}
		return;
	}
	try {
		const result = await handler(params);
		if (id !== undefined) {
			send({ id, result: result ?? null });
		}
	} catch (error) {
		console.error(error);
		if (id !== undefined) {
			send({ id, error: { code: INTERNAL_ERROR, message: String(error) } });
		}
	}
}

let received = Buffer.alloc(0);
process.stdin.on("data", (chunk) => {
	received = Buffer.concat([received, chunk]);
	for (;;) {
		const headerEnd = received.indexOf("\r\n\r\n");
		if (headerEnd < 0) {
			return;
		}
		const header = received.subarray(0, headerEnd).toString();
		const length = Number(/content-length:\s*(\d+)/i.exec(header)?.[1]);
		const contentStart = headerEnd + 4;
		if (!Number.isInteger(length)) {
			console.error("a message without a length arrived");
			process.exit(1);
		}
		if (received.length < contentStart + length) {
			return;
		}
		const content = received.subarray(contentStart, contentStart + length).toString();
		received = received.subarray(contentStart + length);
		void receive(JSON.parse(content));
	}
});
process.stdin.on("end", () => process.exit(0));
