const CATALOG_URL = "/api/v1/extensions.json";

/** Lists the languages that people can install now. Without them, the text above says enough. */
async function showLanguages(list: HTMLElement): Promise<void> {
	const response = await fetch(CATALOG_URL);
	if (!response.ok) {
		return;
	}
	const catalog: unknown = await response.json();
	const items = extensionNames(catalog).map((name) => {
		const item = document.createElement("li");
		item.textContent = name;
		return item;
	});
	list.replaceChildren(...items);
	list.hidden = items.length === 0;
}

function extensionNames(catalog: unknown): Array<string> {
	if (typeof catalog !== "object" || catalog === null || !("extensions" in catalog)) {
		return [];
	}
	const { extensions } = catalog;
	return Array.isArray(extensions)
		? extensions.flatMap((extension: unknown) =>
				typeof extension === "object" &&
				extension !== null &&
				"name" in extension &&
				typeof extension.name === "string"
					? [extension.name]
					: [],
			)
		: [];
}

const languages = document.querySelector<HTMLElement>("#languages");
if (languages) {
	showLanguages(languages).catch((error: unknown) => {
		console.warn("The list of languages could not be loaded.", error);
	});
}
