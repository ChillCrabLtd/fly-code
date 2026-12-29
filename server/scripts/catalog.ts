import { z } from "zod";
import { EXTENSION_ID, VERSION, archiveKey, archiveKeyFromPath } from "../src/archives.ts";

/** The number that changes when older versions of the app could not read the catalog any more. */
export const CATALOG_FORMAT = 1;

const text = z.string().trim().min(1);
const version = z.string().regex(VERSION, "has to be a version such as 1.2.0");

const description = {
	id: z.string().max(64).regex(EXTENSION_ID, "is not a valid extension id"),
	name: text,
	description: text,
	/** Empty if the extension only adds a language server to languages of others. */
	languages: z.array(text),
	/** File suffixes without the leading dot. */
	suffixes: z.array(text),
};

/** What the build of an extension says about it, in its `extension.json`. */
export const BuiltExtension = z.object({
	...description,
	version,
	/** The oldest version of the app that can run this version of the extension. */
	min_app_version: version,
});
export type BuiltExtension = z.infer<typeof BuiltExtension>;

/** The archive of a build, as far as the catalog is concerned. */
const ArchiveSummary = z.object({
	size: z.int().positive(),
	/** In lowercase hexadecimal. */
	sha256: z.string().regex(/^[0-9a-f]{64}$/),
});
export type ArchiveSummary = z.infer<typeof ArchiveSummary>;

/** An archive that people can install. */
const PublishedVersion = ArchiveSummary.extend({
	version,
	min_app_version: version,
	/** Relative to the address of the catalog, like every path in it. */
	archive: text,
});

/** The list that the app downloads. */
export const Catalog = z.object({
	format: z.literal(CATALOG_FORMAT),
	extensions: z.array(
		z.object({
			...description,
			icon: text.nullable(),
			/** Only the newest version is kept. It is a list because the app reads one. */
			versions: z.array(PublishedVersion).min(1),
		}),
	),
});
export type Catalog = z.infer<typeof Catalog>;

/**
 * Returns the catalog with a build as the only version of its extension. Publishing the same
 * archive again changes nothing. An archive that differs from the published one of its version is
 * refused, and so is an older version.
 */
export function publish(
	catalog: Catalog,
	built: BuiltExtension,
	archive: ArchiveSummary,
	icon: string | null,
): Catalog {
	const previous = catalog.extensions.find(({ id }) => id === built.id);
	for (const published of previous?.versions ?? []) {
		const order = compareVersions(built.version, published.version);
		if (order < 0) {
			throw new Error(
				`${built.id} ${built.version} is older than the published ${published.version}`,
			);
		}
		if (order === 0 && published.sha256 !== archive.sha256) {
			throw new Error(
				`${built.id} ${built.version} is already published with different content: raise its version`,
			);
		}
	}

	const { version, min_app_version, ...described } = built;
	const extension = {
		...described,
		icon,
		versions: [
			{
				version,
				min_app_version,
				archive: archiveKey(built.id, version),
				size: archive.size,
				sha256: archive.sha256,
			},
		],
	};
	return {
		format: CATALOG_FORMAT,
		extensions: [...catalog.extensions.filter(({ id }) => id !== built.id), extension].toSorted(
			(a, b) => a.name.localeCompare(b.name, "en"),
		),
	};
}

/** The keys of the archives that the catalog does not name. Everything else is left out. */
export function outdatedArchives(catalog: Catalog, keys: Array<string>): Array<string> {
	const current = new Set(
		catalog.extensions.flatMap(({ versions }) => versions.map(({ archive }) => archive)),
	);
	return keys.filter((key) => archiveKeyFromPath(`/api/v1/${key}`) === key && !current.has(key));
}

function compareVersions(a: string, b: string): number {
	return a.localeCompare(b, "en", { numeric: true });
}
