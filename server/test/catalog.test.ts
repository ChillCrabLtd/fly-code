import { describe, expect, it } from "vite-plus/test";
import { BuiltExtension, Catalog, publish } from "../scripts/catalog.ts";

const EMPTY: Catalog = { format: 1, extensions: [] };
const SWIFT: BuiltExtension = {
	id: "swift",
	name: "Swift",
	description: "Swift support.",
	version: "0.1.0",
	min_app_version: "0.1.0",
	languages: ["Swift"],
	suffixes: ["swift"],
};
const ARCHIVE = { size: 8, sha256: "a".repeat(64) };

describe("publish", () => {
	it("adds an extension and is safe to repeat", () => {
		const once = publish(EMPTY, SWIFT, ARCHIVE, "icons/swift.svg");
		expect(once.extensions[0]?.versions).toEqual([
			{
				version: "0.1.0",
				min_app_version: "0.1.0",
				archive: "archives/swift/swift-0.1.0.tar.gz",
				size: 8,
				sha256: "a".repeat(64),
			},
		]);
		expect(publish(once, SWIFT, ARCHIVE, "icons/swift.svg")).toEqual(once);
		expect(Catalog.parse(once)).toEqual(once);
	});

	it("keeps older versions and sorts by number, not by text", () => {
		let catalog = EMPTY;
		for (const version of ["0.9.0", "0.10.0", "0.2.0"]) {
			catalog = publish(catalog, { ...SWIFT, version }, { size: 8, sha256: version }, null);
		}
		expect(catalog.extensions[0]?.versions.map(({ version }) => version)).toEqual([
			"0.10.0",
			"0.9.0",
			"0.2.0",
		]);
	});

	it("describes an extension by its newest version", () => {
		const newer = publish(EMPTY, { ...SWIFT, version: "0.2.0", name: "New" }, ARCHIVE, null);
		const both = publish(
			newer,
			{ ...SWIFT, name: "Old" },
			{ size: 8, sha256: "b".repeat(64) },
			null,
		);
		expect(both.extensions[0]?.name).toBe("New");
	});

	it("refuses to change a published version", () => {
		const catalog = publish(EMPTY, SWIFT, ARCHIVE, null);
		expect(() => publish(catalog, SWIFT, { size: 8, sha256: "b".repeat(64) }, null)).toThrow(
			"raise its version",
		);
	});
});

describe("parsing", () => {
	it("accepts a complete build", () => {
		expect(BuiltExtension.parse({ ...SWIFT, other: 1 })).toEqual(SWIFT);
	});

	it("accepts an extension that only has a language server", () => {
		const serverOnly = { ...SWIFT, languages: [], suffixes: [] };
		expect(BuiltExtension.parse(serverOnly)).toEqual(serverOnly);
	});

	it.each([
		{ ...SWIFT, id: "../swift" },
		{ ...SWIFT, id: "Swift" },
		{ ...SWIFT, version: "0.1" },
		{ ...SWIFT, min_app_version: "v1.0.0" },
		{ ...SWIFT, languages: [""] },
		{ ...SWIFT, suffixes: "swift" },
		{ ...SWIFT, name: " " },
		[],
		null,
	])("refuses %j", (value) => {
		expect(() => BuiltExtension.parse(value)).toThrow();
	});

	it("refuses a catalog of another format", () => {
		expect(() => Catalog.parse({ format: 2, extensions: [] })).toThrow();
	});
});
