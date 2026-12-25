import { env, exports } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vite-plus/test";
import { archiveKey } from "../src/archives.ts";

const ARCHIVE = new Uint8Array([0x1f, 0x8b, 0x08, 0, 1, 2, 3, 4]);
const URL_OF_ARCHIVE = "https://example.com/api/v1/archives/swift/swift-0.1.0.tar.gz";

function send(url: string, init?: RequestInit): Promise<Response> {
	return exports.default.fetch(new Request(url, init));
}

beforeEach(async () => {
	await env.ARCHIVES.put(archiveKey("swift", "0.1.0"), ARCHIVE);
});

describe("archives", () => {
	it("are served whole and may be cached for good", async () => {
		const response = await send(URL_OF_ARCHIVE);
		expect(response.status).toBe(200);
		expect(response.headers.get("Content-Type")).toBe("application/gzip");
		expect(response.headers.get("Content-Encoding")).toBeNull();
		expect(response.headers.get("Content-Length")).toBe(String(ARCHIVE.length));
		expect(response.headers.get("Cache-Control")).toBe("public, max-age=31536000, immutable");
		expect(new Uint8Array(await response.arrayBuffer())).toEqual(ARCHIVE);
	});

	it("are described by HEAD without a body", async () => {
		const response = await send(URL_OF_ARCHIVE, { method: "HEAD" });
		expect(response.status).toBe(200);
		expect(response.headers.get("Content-Length")).toBe(String(ARCHIVE.length));
		expect(await response.text()).toBe("");
	});

	it("are not sent again to a client that has them", async () => {
		const etag = (await send(URL_OF_ARCHIVE, { method: "HEAD" })).headers.get("ETag") ?? "";
		expect(etag).toMatch(/^"[0-9a-f]+"$/);
		const response = await send(URL_OF_ARCHIVE, { headers: { "If-None-Match": etag } });
		expect(response.status).toBe(304);
		expect(response.headers.get("ETag")).toBe(etag);
		expect(await response.text()).toBe("");
	});

	it("respect a failed If-Match", async () => {
		const response = await send(URL_OF_ARCHIVE, { headers: { "If-Match": '"other"' } });
		expect(response.status).toBe(412);
	});

	it("can only be read", async () => {
		for (const method of ["POST", "PUT", "DELETE"]) {
			const response = await send(URL_OF_ARCHIVE, { method });
			expect(response.status).toBe(405);
			expect(response.headers.get("Allow")).toBe("GET, HEAD");
		}
		expect(await env.ARCHIVES.head(archiveKey("swift", "0.1.0"))).not.toBeNull();
	});
});

describe("unknown paths", () => {
	it.each([
		"/no-such-page",
		"/api/v1/",
		"/api/v1/archives/swift/swift-0.2.0.tar.gz",
		"/api/v1/archives/swift/kotlin-0.1.0.tar.gz",
		"/api/v1/archives/swift/swift-0.1.tar.gz",
		"/api/v1/archives/swift/../swift/swift-0.1.0.tar.gz.sig",
		"/api/v1/archives/%2e%2e/swift-0.1.0.tar.gz",
		"/v1/archives/swift/swift-0.1.0.tar.gz",
	])("%s is answered with a problem that is not cached", async (path) => {
		const response = await send(`https://example.com${path}`);
		expect(response.status).toBe(404);
		expect(response.headers.get("Content-Type")).toBe("application/problem+json");
		expect(response.headers.get("Cache-Control")).toBe("no-store");
		expect(await response.json()).toEqual({ status: 404, title: "Not Found" });
	});
});
