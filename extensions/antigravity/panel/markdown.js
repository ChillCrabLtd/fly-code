import { el } from "./dom.js";

const INLINE = new RegExp(
  [
    /(?<ticks>`+)(?<code>[\s\S]+?)\k<ticks>(?!`)/,
    /\*\*(?<strong>[^\s*](?:[\s\S]*?[^\s])?)\*\*/,
    /(?<![\w*])\*(?<em>[^\s*](?:[^*]*?[^\s*])?)\*(?!\w)/,
    /(?<!\w)_(?<em2>[^\s_](?:[^_]*?[^\s_])?)_(?!\w)/,
    /~~(?<del>[^~]+)~~/,
    /!?\[(?<label>(?:[^[\]]|\[[^\]]*\])*)\]\(<?(?<href>[^\s)>]+)>?(?:\s+"[^"]*")?\)/,
    /(?<url>https?:\/\/[^\s<>)\]]*[^\s<>)\].,;:!?'"])/,
  ]
    .map((pattern) => pattern.source)
    .join("|"),
  "g",
);

const LIST_ITEM = /^(\s*)(?:[-*+]|(\d+)[.)])\s+(.*)$/;

export function renderMarkdown(source, onOpenFile) {
  const inline = (text) => renderInline(text, onOpenFile);
  return el("div", { class: "markdown" }, renderBlocks(source.split("\n"), inline));
}

function renderBlocks(lines, inline) {
  const blocks = [];
  let index = 0;

  while (index < lines.length) {
    const line = lines[index];

    const fence = line.match(/^\s*(`{3,}|~{3,})/);
    if (fence) {
      const code = [];
      const end = new RegExp(`^\\s*${fence[1][0]}{${fence[1].length},}\\s*$`);
      for (index++; index < lines.length && !end.test(lines[index]); index++) {
        code.push(lines[index]);
      }
      index++;
      blocks.push(el("pre", {}, el("code", {}, code.join("\n"))));
      continue;
    }

    const heading = line.match(/^(#{1,6})\s+(.*?)\s*#*$/);
    if (heading) {
      const level = Math.min(heading[1].length + 1, 4);
      blocks.push(el(`h${level}`, {}, inline(heading[2])));
      index++;
      continue;
    }

    if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) {
      blocks.push(el("hr"));
      index++;
      continue;
    }

    if (/^\s*>/.test(line)) {
      const quote = [];
      for (; index < lines.length && /^\s*>/.test(lines[index]); index++) {
        quote.push(lines[index].replace(/^\s*> ?/, ""));
      }
      blocks.push(el("blockquote", {}, renderBlocks(quote, inline)));
      continue;
    }

    if (line.includes("|") && /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(lines[index + 1] ?? "")) {
      const rows = [];
      for (; index < lines.length && lines[index].includes("|"); index++) rows.push(lines[index]);
      blocks.push(renderTable(rows, inline));
      continue;
    }

    if (LIST_ITEM.test(line)) {
      const [list, next] = renderList(lines, index, inline);
      blocks.push(list);
      index = next;
      continue;
    }

    if (!line.trim()) {
      index++;
      continue;
    }

    const paragraph = [];
    for (; index < lines.length && lines[index].trim() && !startsBlock(lines[index], paragraph); index++) {
      paragraph.push(lines[index].trim());
    }
    blocks.push(el("p", {}, inline(paragraph.join("\n"))));
  }

  return blocks;
}

function startsBlock(line, paragraph) {
  return paragraph.length > 0 && (/^\s*(`{3,}|~{3,}|#{1,6}\s|>)/.test(line) || LIST_ITEM.test(line));
}

function renderList(lines, start, inline) {
  const [, indent, number] = lines[start].match(LIST_ITEM);
  const list = number === undefined ? el("ul") : el("ol", { start: number });
  let index = start;

  while (index < lines.length) {
    const item = lines[index].match(LIST_ITEM);
    if (!item || item[1].length !== indent.length || (item[2] === undefined) !== (number === undefined)) break;
    const body = [item[3]];
    for (index++; index < lines.length; index++) {
      const line = lines[index];
      const depth = line.length - line.trimStart().length;
      const continues = line.trim()
        ? depth > indent.length
        : (lines[index + 1] ?? "").search(/\S/) > indent.length;
      if (!continues) break;
      body.push(line.slice(Math.min(depth, indent.length + 2)));
    }
    const content = renderBlocks(body, inline);
    if (content[0]?.tagName === "P") content.splice(0, 1, ...content[0].childNodes);
    list.append(el("li", {}, content));
    while (index < lines.length && !lines[index].trim() && LIST_ITEM.test(lines[index + 1] ?? "")) index++;
  }

  return [list, index];
}

function renderTable(rows, inline) {
  const cells = (row) =>
    row
      .trim()
      .replace(/^\||\|$/g, "")
      .split(/(?<!\\)\|/)
      .map((cell) => cell.trim().replaceAll("\\|", "|"));
  const [head, , ...body] = rows;
  return el(
    "table",
    {},
    el("thead", {}, el("tr", {}, cells(head).map((cell) => el("th", {}, inline(cell))))),
    el("tbody", {}, body.map((row) => el("tr", {}, cells(row).map((cell) => el("td", {}, inline(cell)))))),
  );
}

function renderInline(text, onOpenFile) {
  const nodes = [];
  let end = 0;
  const nested = (source) => renderInline(source, onOpenFile);

  for (const match of text.matchAll(INLINE)) {
    const { code, strong, em, em2, del, label, href, url } = match.groups;
    nodes.push(text.slice(end, match.index));
    end = match.index + match[0].length;
    if (code !== undefined) nodes.push(el("code", {}, code.replace(/^ (.*\S.*) $/s, "$1")));
    else if (strong !== undefined) nodes.push(el("strong", {}, nested(strong)));
    else if (em !== undefined || em2 !== undefined) nodes.push(el("em", {}, nested(em ?? em2)));
    else if (del !== undefined) nodes.push(el("del", {}, nested(del)));
    else if (url !== undefined) nodes.push(el("a", { href: url }, url));
    else nodes.push(renderLink(label, href, nested, onOpenFile));
  }

  nodes.push(text.slice(end));
  return nodes.filter((node) => node !== "");
}

function renderLink(label, href, nested, onOpenFile) {
  if (/^(https?|mailto):/.test(href)) return el("a", { href }, nested(label));
  const file = parseFile(href);
  if (!file) return label;
  return el(
    "button",
    { type: "button", class: "location", title: file.path, onclick: () => onOpenFile(file) },
    label.replaceAll("`", ""),
  );
}

/** Reads links such as `file:///a/b.rs#L12` and `/a/b.rs:12`. */
function parseFile(href) {
  let path;
  try {
    path = decodeURIComponent(href.replace(/^file:\/\//, ""));
  } catch {
    return null;
  }
  const match = path.match(/^(\/.*?)(?:(?:#L|:)(\d+)[-:\dL]*)?$/);
  return match && { path: match[1], line: match[2] ? Number(match[2]) : undefined };
}
