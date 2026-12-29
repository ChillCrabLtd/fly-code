import { z } from "zod";
import { EXTENSION_ID, VERSION, archiveKey } from "../src/archives.ts";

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
			/** Every version that was ever published, the newest first. */
			versions: z.array(PublishedVersion).min(1),
		}),
	),
});
export type Catalog = z.infer<typeof Catalog>;

/**
 * Returns the catalog with a build added to it. Publishing the same archive again changes
 * nothing, and an archive that differs from the published one of its version is refused.
 */
export function publish(
	catalog: Catalog,
	built: BuiltExtension,
	archive: ArchiveSummary,
	icon: string | null,
): Catalog {
	const previous = catalog.extensions.find(({ id }) => id === built.id);
	const published = previous?.versions.find((entry) => entry.version === built.version);
	if (published && published.sha256 !== archive.sha256) {
		throw new Error(
			`${built.id} ${built.version} is already published with different content: raise its version`,
		);
	}

	const versions = [
		...(previous?.versions ?? []).filter((entry) => entry.version !== built.version),
		{
			version: built.version,
			min_app_version: built.min_app_version,
			archive: archiveKey(built.id, built.version),
			size: archive.size,
			sha256: archive.sha256,
		},
	].toSorted((a, b) => compareVersions(b.version, a.version));

	const isNewest = versions[0]?.version === built.version;
	const { version: _version, min_app_version: _minAppVersion, ...described } = built;
	const extension =
		previous && !isNewest ? { ...previous, versions } : { ...described, icon, versions };
	return {
		format: CATALOG_FORMAT,
		extensions: [...catalog.extensions.filter(({ id }) => id !== built.id), extension].toSorted(
			(a, b) => a.name.localeCompare(b.name, "en"),
		),
	};
}

function compareVersions(a: string, b: string): number {
	return a.localeCompare(b, "en", { numeric: true });
}
