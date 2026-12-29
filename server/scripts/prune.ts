import { execFile } from "node:child_process";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { z } from "zod";
import { BUCKET_NAME } from "../bucket.ts";
import { Catalog, outdatedArchives } from "./catalog.ts";

const run = promisify(execFile);
const SERVER_DIRECTORY = path.dirname(import.meta.dirname);
const CATALOG_ADDRESS = "https://flycode.chillcrab.com/api/v1/extensions.json";

/** Archives that a single run looks at. What is left over is found by the next run. */
const MAX_LISTED = 1000;

const Listing = z.array(z.object({ key: z.string() }));

const local = await readFile(path.join(SERVER_DIRECTORY, "public/api/v1/extensions.json"), "utf8");
const catalog = Catalog.parse(JSON.parse(local));
const response = await fetch(CATALOG_ADDRESS, { cache: "no-store" });
const published = response.ok ? Catalog.parse(await response.json()) : undefined;
if (JSON.stringify(published) !== JSON.stringify(catalog)) {
	throw new Error("the published catalog is not the one in this folder yet: deploy it first");
}

const { stdout } = await cf("list", "--prefix=archives/", `--per-page=${MAX_LISTED}`);
const outdated = outdatedArchives(
	catalog,
	Listing.parse(JSON.parse(stdout)).map(({ key }) => key),
);
for (const key of outdated) {
	await cf("delete", key, "--force");
	console.log(`Deleted ${key}`);
}
console.log(`Deleted ${outdated.length} old archives from the bucket ${BUCKET_NAME}.`);

function cf(...args: Array<string>): Promise<{ stdout: string }> {
	return run(
		path.join(SERVER_DIRECTORY, "node_modules/.bin/cf"),
		["r2", "objects", ...args, `--bucket-name=${BUCKET_NAME}`],
		{ cwd: SERVER_DIRECTORY },
	);
}
