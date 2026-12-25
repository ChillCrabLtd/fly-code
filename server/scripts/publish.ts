import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFile, mkdir, readFile, readdir, rename, writeFile } from "node:fs/promises";
import path from "node:path";
import { parseArgs, promisify } from "node:util";
import { BUCKET_NAME } from "../bucket.ts";
import { archiveKey } from "../src/archives.ts";
import { BuiltExtension, Catalog, publish } from "./catalog.ts";

const run = promisify(execFile);
const SERVER_DIRECTORY = path.dirname(import.meta.dirname);
const CATALOG_FILE = path.join(SERVER_DIRECTORY, "public/api/v1/extensions.json");
const ICON_DIRECTORY = path.join(SERVER_DIRECTORY, "public/api/v1/icons");

/** Refuses anything that is far too big to be a language. */
const MAX_ARCHIVE_BYTES = 32 * 1024 * 1024;
const PARALLEL_UPLOADS = 4;

interface Upload {
	key: string;
	file: string;
}

const { values: options, positionals } = parseArgs({
	allowPositionals: true,
	options: { local: { type: "boolean", default: false } },
});
const buildDirectory = path.resolve(
	positionals[0] ?? path.join(SERVER_DIRECTORY, "../target/extension-server"),
);

const { catalog, uploads } = await collect(
	Catalog.parse(JSON.parse(await readFile(CATALOG_FILE, "utf8"))),
	buildDirectory,
);
await uploadAll(uploads, options.local);
await writeCatalog(catalog);
console.log(
	`Published ${uploads.length} archives ${options.local ? "locally" : `to the bucket ${BUCKET_NAME}`}.`,
);

/** Adds every build to the catalog before anything is uploaded, so a bad build stops it all. */
async function collect(
	current: Catalog,
	directory: string,
): Promise<{ catalog: Catalog; uploads: Array<Upload> }> {
	const entries = await readdir(directory, { withFileTypes: true });
	const builds = entries.filter((entry) => entry.isDirectory()).map(({ name }) => name);
	if (builds.length === 0) {
		throw new Error(`${directory} has no extensions: build them first`);
	}

	let updated = current;
	const uploads: Array<Upload> = [];
	await mkdir(ICON_DIRECTORY, { recursive: true });
	for (const name of builds.sort()) {
		const build = path.join(directory, name);
		const built = BuiltExtension.parse(
			JSON.parse(await readFile(path.join(build, "extension.json"), "utf8")),
		);
		if (built.id !== name) {
			throw new Error(`the folder ${name} contains the extension ${built.id}`);
		}
		const file = path.join(build, "archive.tar.gz");
		const archive = await readFile(file);
		if (archive.length === 0 || archive.length > MAX_ARCHIVE_BYTES) {
			throw new Error(`${built.id}: the archive has ${archive.length} bytes`);
		}
		const sha256 = createHash("sha256").update(archive).digest("hex");
		const icon = await copyIcon(build, built.id);
		updated = publish(updated, built, { size: archive.length, sha256 }, icon);
		uploads.push({ key: archiveKey(built.id, built.version), file });
	}
	return { catalog: updated, uploads };
}

async function copyIcon(build: string, id: string): Promise<string | null> {
	try {
		await copyFile(path.join(build, "icon.svg"), path.join(ICON_DIRECTORY, `${id}.svg`));
		return `icons/${id}.svg`;
	} catch (error) {
		if (error instanceof Error && "code" in error && error.code === "ENOENT") {
			return null;
		}
		throw error;
	}
}

/** Archives go first: the catalog must never name one that cannot be downloaded yet. */
async function uploadAll(uploads: Array<Upload>, isLocal: boolean): Promise<void> {
	const pending = [...uploads];
	const upload = async (): Promise<void> => {
		for (let next = pending.shift(); next; next = pending.shift()) {
			await run(
				path.join(SERVER_DIRECTORY, "node_modules/.bin/cf"),
				[
					"r2",
					"objects",
					"put",
					next.key,
					`--bucket-name=${BUCKET_NAME}`,
					`--file=${next.file}`,
					"--content-type=application/gzip",
					...(isLocal ? ["--local"] : []),
				],
				{ cwd: SERVER_DIRECTORY },
			);
			console.log(next.key);
		}
	};
	await Promise.all(Array.from({ length: isLocal ? 1 : PARALLEL_UPLOADS }, upload));
}

async function writeCatalog(updated: Catalog): Promise<void> {
	const temporary = `${CATALOG_FILE}.tmp`;
	await writeFile(temporary, `${JSON.stringify(updated, undefined, "\t")}\n`);
	await rename(temporary, CATALOG_FILE);
}
