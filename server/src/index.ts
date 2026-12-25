import { env } from "cloudflare:workers";
import { archiveKeyFromPath } from "./archives.ts";

/** Published archives never change, so clients and proxies may keep them for good. */
const ARCHIVE_CACHE_CONTROL = "public, max-age=31536000, immutable";

/**
 * Serves the extension archives. The website, the catalog and the icons are static assets, which
 * are answered before this Worker runs.
 */
export default {
	async fetch(request): Promise<Response> {
		const { pathname } = new URL(request.url);
		const key = archiveKeyFromPath(pathname);
		if (key === undefined) {
			return problem(404, "Not Found");
		}

		try {
			switch (request.method) {
				case "GET":
					return await getArchive(key, request.headers);
				case "HEAD":
					return await headArchive(key);
				default:
					return problem(405, "Method Not Allowed", { Allow: "GET, HEAD" });
			}
		} catch (error) {
			console.error({
				message: "archive could not be read",
				key,
				error: error instanceof Error ? error.message : String(error),
			});
			return problem(503, "Service Unavailable", { "Retry-After": "30" });
		}
	},
} satisfies ExportedHandler;

async function getArchive(key: string, requestHeaders: Headers): Promise<Response> {
	const object = await env.ARCHIVES.get(key, { onlyIf: requestHeaders });
	if (object === null) {
		return problem(404, "Not Found");
	}
	if ("body" in object) {
		return new Response(object.body, { headers: archiveHeaders(object) });
	}
	const isRevalidation =
		requestHeaders.has("If-None-Match") || requestHeaders.has("If-Modified-Since");
	return isRevalidation
		? new Response(null, { status: 304, headers: validatorHeaders(object) })
		: problem(412, "Precondition Failed");
}

async function headArchive(key: string): Promise<Response> {
	const object = await env.ARCHIVES.head(key);
	return object === null
		? problem(404, "Not Found")
		: new Response(null, { headers: archiveHeaders(object) });
}

function validatorHeaders(object: R2Object): Headers {
	return new Headers({
		"Cache-Control": ARCHIVE_CACHE_CONTROL,
		ETag: object.httpEtag,
		"Last-Modified": object.uploaded.toUTCString(),
	});
}

function archiveHeaders(object: R2Object): Headers {
	const headers = validatorHeaders(object);
	headers.set("Content-Length", String(object.size));
	headers.set("Content-Type", "application/gzip");
	headers.set("X-Content-Type-Options", "nosniff");
	return headers;
}

/** An error in the format of RFC 9457. Errors are never cached, so a new release shows at once. */
function problem(status: number, title: string, headers: Record<string, string> = {}): Response {
	return Response.json(
		{ status, title },
		{
			status,
			headers: {
				...headers,
				"Cache-Control": "no-store",
				"Content-Type": "application/problem+json",
			},
		},
	);
}
