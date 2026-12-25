/** Lowercase words joined by single hyphens, such as `c-cpp`. */
export const EXTENSION_ID = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

/** A release version without build metadata, such as `1.2.0`. */
export const VERSION = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;

const ARCHIVE_PATH = /^\/api\/v1\/(archives\/([a-z0-9-]{1,64})\/\2-(\d[\d.]{0,30})\.tar\.gz)$/;

/** The key of an archive in the bucket, which is also its path below `/api/v1/`. */
export function archiveKey(id: string, version: string): string {
	return `archives/${id}/${id}-${version}.tar.gz`;
}

/**
 * The key that a request path refers to, or `undefined` if no archive can have this path.
 * Such requests are answered without a read from the bucket.
 */
export function archiveKeyFromPath(pathname: string): string | undefined {
	const match = ARCHIVE_PATH.exec(pathname);
	if (!match) {
		return undefined;
	}
	const [, key, id, version] = match;
	return key && id && version && EXTENSION_ID.test(id) && VERSION.test(version) ? key : undefined;
}
