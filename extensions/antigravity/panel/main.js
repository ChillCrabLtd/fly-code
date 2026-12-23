import { el } from "./dom.js";
import { renderMarkdown } from "./markdown.js";

const { flycode } = window;
const $ = (id) => document.getElementById(id);

const transcript = $("transcript");
const prompt = $("prompt");

/** The open session without its entries, as the host last described it. */
let session = null;
/** The elements of the session's entries, by index. */
let entryElements = [];
/** Files to send along with the next message. */
let files = [];
/** Which foldable parts the user opened or closed, so that updates keep them that way. */
const folds = new Map();
/** The session's error that was last shown. Other messages must not be cleared by an update. */
let shownError = null;
/** Whether the page is waiting for the user to set up an agent. */
let needsSetup = false;
/** Goes up when another session is started, so that answers for an older one are ignored. */
let generation = 0;

async function start() {
  const { sessions } = await flycode.request("session.list");
  if (sessions.length > 0) {
    showSession(sessions.at(-1));
  } else {
    await createSession();
  }
}

async function createSession() {
  const current = ++generation;
  const previous = session;
  session = null;
  shownError = null;
  needsSetup = false;
  setStatus(null);
  entryElements = [];
  folds.clear();
  transcript.replaceChildren();
  $("composer").hidden = true;
  $("new-session").hidden = true;
  renderSession();
  if (previous) flycode.request("session.close", { session: previous.id }).catch(showError);

  const { agents } = await flycode.request("agents.list");
  if (current !== generation) return;
  if (agents.length === 0) {
    showSetup();
    return;
  }

  const agent = agents[0].id;
  setStatus("Starting Antigravity…");
  try {
    const created = await flycode.request("session.create", { agent });
    if (current !== generation) {
      flycode.request("session.close", { session: created.id }).catch(showError);
      return;
    }
    setStatus(null);
    showSession(created);
  } catch (error) {
    if (current !== generation) return;
    setStatus(null);
    if (error.code === "authRequired") showSignIn(agent, error);
    else showStartError(error);
  }
}

function showSetup() {
  needsSetup = true;
  transcript.replaceChildren(
    el("p", {}, "Antigravity is not set up yet. Install “Google Antigravity” from the agent registry."),
    el(
      "div",
      { class: "actions" },
      el(
        "button",
        {
          type: "button",
          class: "primary",
          onclick: () => flycode.request("agents.openRegistry").catch(showError),
        },
        "Open the agent registry",
      ),
    ),
    el("p", { class: "muted" }, "To use an Antigravity CLI that is already installed, add this to your settings:"),
    el(
      "pre",
      {},
      `"agent_servers": {
  "Antigravity": {
    "type": "custom",
    "command": "agy",
    "args": ["acp"]
  }
}`,
    ),
  );
}

function showSignIn(agent, { message, data }) {
  const signIn = async (method) => {
    setStatus("Waiting for you to sign in…");
    try {
      await flycode.request("agent.authenticate", { agent, method });
      setStatus(null);
      await createSession();
    } catch (error) {
      showError(error);
    }
  };
  transcript.replaceChildren(
    el("p", {}, message),
    data.authMethods.map(({ id, name, description }) => [
      el(
        "div",
        { class: "actions" },
        el("button", { type: "button", onclick: () => signIn(id) }, name),
      ),
      el("p", { class: "muted" }, description ?? ""),
    ]).flat(),
  );
}

function showStartError({ code, message }) {
  const retry = el("button", { type: "button", onclick: () => createSession().catch(showError) }, "Try again");
  transcript.replaceChildren(
    el("p", { class: code === "noProject" ? "muted" : "error" }, message),
    el("div", { class: "actions" }, retry),
  );
}

function showSession(snapshot) {
  transcript.replaceChildren();
  entryElements = [];
  updateSession(snapshot);
  $("composer").hidden = false;
  $("new-session").hidden = false;
}

function updateSession({ entries, ...state }) {
  const isAtBottom = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 40;
  session = state;
  for (const removed of entryElements.splice(state.entryCount)) removed?.remove();
  for (const entry of entries) {
    const element = renderEntry(entry);
    if (entryElements[entry.index]) {
      entryElements[entry.index].replaceWith(element);
    } else {
      const next = entryElements.slice(entry.index + 1).find(Boolean);
      transcript.insertBefore(element, next ?? null);
    }
    entryElements[entry.index] = element;
  }
  renderSession();
  if (isAtBottom) transcript.scrollTop = transcript.scrollHeight;
}

function renderSession() {
  $("title").textContent = session?.title || "Antigravity";
  const isRunning = session?.status === "running";
  $("stop").hidden = !isRunning;
  $("send").hidden = isRunning;
  if (session && session.error !== shownError) {
    shownError = session.error;
    setStatus(shownError, "error");
  }
  renderPlan(session?.plan ?? []);
  renderPermissions(session?.permissions ?? []);
  renderOptions(session?.configOptions ?? []);
  const { usedTokens, maxTokens } = session?.usage ?? {};
  $("usage").textContent = usedTokens && maxTokens ? `${Math.round((100 * usedTokens) / maxTokens)}%` : "";
}

function renderEntry(entry) {
  switch (entry.type) {
    case "user":
      return el("div", { class: "entry user" }, renderMarkdown(entry.text, openFile));
    case "assistant":
      return el(
        "div",
        { class: "entry assistant" },
        entry.chunks.map((chunk, index) =>
          chunk.type === "thought"
            ? fold(`${entry.index}/${index}`, "thought", "Thinking", () => renderMarkdown(chunk.text, openFile))
            : renderMarkdown(chunk.text, openFile),
        ),
      );
    case "tool":
      return renderTool(entry);
    default:
      return el("div", { class: "entry notice" }, renderMarkdown(entry.text, openFile));
  }
}

const TOOL_STATES = {
  pending: "queued",
  waiting: "needs permission",
  running: "running",
  paused: "paused",
  failed: "failed",
  rejected: "rejected",
  canceled: "canceled",
};

function renderTool(tool) {
  const title = el("span", {}, tool.title.replaceAll("`", "").split("\n")[0]);
  const state = TOOL_STATES[tool.status];
  const summary = [title, state && el("span", { class: `state ${tool.status}` }, state)];
  return el(
    "div",
    { class: "entry tool" },
    fold(tool.id, "", summary, () => [
      tool.locations.map(({ path, line }) =>
        el(
          "div",
          {},
          el(
            "button",
            { type: "button", class: "location", title: path, onclick: () => openFile({ path, line: line ?? undefined }) },
            path.split("/").at(-1) + (line ? `:${line}` : ""),
          ),
        ),
      ),
      tool.content.map(renderToolContent),
    ].flat()),
  );
}

function renderToolContent(content) {
  switch (content.type) {
    case "diff":
      return el(
        "pre",
        {},
        content.text.split("\n").map((line) => {
          const kind = { "+": "added", "-": "removed", "@": "hunk" }[line[0]];
          return el("span", { class: kind ?? "" }, `${line}\n`);
        }),
      );
    case "terminal":
      return el("pre", {}, content.text || (content.running ? "Running…" : "No output"));
    default:
      return renderMarkdown(content.text, openFile);
  }
}

/** A foldable part. Its contents are only built when it is open. */
function fold(key, className, summary, build) {
  const details = el("details", { class: className }, el("summary", {}, summary));
  const fill = () => {
    if (details.open && details.childElementCount === 1) details.append(...[build()].flat());
  };
  details.open = folds.get(key) ?? false;
  fill();
  details.addEventListener("toggle", () => {
    folds.set(key, details.open);
    fill();
  });
  return details;
}

function renderPlan(plan) {
  $("plan").hidden = plan.length === 0 || plan.every(({ status }) => status === "completed");
  $("plan").replaceChildren(
    el("ul", {}, plan.map(({ text, status }) => el("li", { class: status }, text))),
  );
}

/** The requests on screen. Drawing them again would take the focus from their buttons. */
let shownPermissions = "";

function renderPermissions(permissions) {
  const shown = JSON.stringify(permissions);
  if (shown === shownPermissions) return;
  shownPermissions = shown;
  $("permissions").replaceChildren(
    ...permissions.map((permission) => {
      const answer = async (event, option) => {
        for (const button of event.target.parentElement.children) button.disabled = true;
        try {
          await flycode.request("session.respondToPermission", {
            session: session.id,
            permission: permission.id,
            option,
          });
        } catch (error) {
          showError(error);
        }
      };
      return el(
        "div",
        { class: "permission" },
        el("p", {}, permission.title.replaceAll("`", "")),
        permission.description && el("p", { class: "muted" }, permission.description),
        el(
          "div",
          { class: "actions" },
          permission.options.map(({ id, name, kind }) =>
            el(
              "button",
              {
                type: "button",
                class: kind === "allow_once" ? "primary" : "",
                onclick: (event) => answer(event, id),
              },
              name,
            ),
          ),
        ),
      );
    }),
  );
}

let shownOptions = "";

function renderOptions(options) {
  const shown = JSON.stringify(options);
  if (shown === shownOptions) return;
  shownOptions = shown;
  $("options").replaceChildren(
    ...options
      .filter(({ type }) => type === "select")
      .map((option) => {
        const choices = option.options.flatMap((choice) => choice.options ?? [choice]);
        const select = el(
          "select",
          { title: option.name, "aria-label": option.name },
          choices.map(({ value, name }) =>
            el("option", { value, selected: value === option.currentValue }, name),
          ),
        );
        select.addEventListener("change", async () => {
          try {
            await flycode.request("session.setConfigOption", {
              session: session.id,
              option: option.configId ?? option.id,
              value: select.value,
            });
          } catch (error) {
            select.value = option.currentValue;
            showError(error);
          }
        });
        return select;
      }),
  );
}

async function send() {
  const text = prompt.value.trim();
  if (!text || !session || session.status === "running") return;
  const sent = { text: prompt.value, files };
  const { id } = session;
  prompt.value = "";
  files = [];
  setStatus(null);
  resizePrompt();
  renderFiles();
  transcript.scrollTop = transcript.scrollHeight;
  try {
    await flycode.request("session.prompt", { session: id, text, files: sent.files });
  } catch (error) {
    if (session?.id !== id) return;
    if (!prompt.value) {
      prompt.value = sent.text;
      files = sent.files;
      resizePrompt();
      renderFiles();
    }
    showError(error);
  }
}

function resizePrompt() {
  prompt.style.height = "auto";
  prompt.style.height = `${prompt.scrollHeight}px`;
  renderCommands();
}

function renderFiles() {
  $("files").replaceChildren(
    ...files.map((path) =>
      el(
        "button",
        {
          type: "button",
          title: `${path}\nClick to leave it out`,
          onclick: () => {
            files = files.filter((other) => other !== path);
            renderFiles();
          },
        },
        `${path.split("/").at(-1)} ×`,
      ),
    ),
  );
}

async function addActiveFile() {
  const { path } = await flycode.request("workspace.activeFile");
  if (path && !files.includes(path)) files.push(path);
  renderFiles();
  prompt.focus();
}

let selectedCommand = 0;

function matchingCommands() {
  const query = prompt.value.match(/^\/(\S*)$/)?.[1];
  if (query === undefined) return [];
  return (session?.commands ?? []).filter(({ name }) => name.startsWith(query));
}

function renderCommands() {
  const commands = matchingCommands();
  selectedCommand = Math.min(selectedCommand, Math.max(commands.length - 1, 0));
  const list = $("commands");
  list.hidden = commands.length === 0;
  list.replaceChildren(
    ...commands.map(({ name, description }, index) =>
      el(
        "li",
        {
          role: "option",
          "aria-selected": String(index === selectedCommand),
          title: description,
          onmousedown: (event) => event.preventDefault(),
          onclick: () => completeCommand(name),
        },
        `/${name}`,
        el("span", { class: "muted" }, description),
      ),
    ),
  );
  list.children[selectedCommand]?.scrollIntoView({ block: "nearest" });
}

function completeCommand(name) {
  prompt.value = `/${name} `;
  prompt.focus();
  resizePrompt();
}

function handlePromptKey(event) {
  if (event.isComposing || event.keyCode === 229) return;

  const commands = matchingCommands();
  if (commands.length > 0) {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step) {
      event.preventDefault();
      selectedCommand = (selectedCommand + step + commands.length) % commands.length;
      renderCommands();
      return;
    }
    const { name } = commands[selectedCommand];
    if (event.key === "Tab" || (event.key === "Enter" && prompt.value !== `/${name}`)) {
      event.preventDefault();
      completeCommand(name);
      return;
    }
  }

  if (event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    send();
  } else if (event.key === "Escape" && session?.status === "running") {
    event.preventDefault();
    stop();
  }
}

function stop() {
  flycode.request("session.cancel", { session: session.id }).catch(showError);
}

function openFile(file) {
  flycode.request("workspace.openFile", file).catch(showError);
}

function setStatus(message, className = "muted") {
  const status = $("status");
  status.hidden = !message;
  status.textContent = message ?? "";
  status.className = className;
}

function showError(error) {
  setStatus(error.message, "error");
}

flycode.on("session.updated", (snapshot) => {
  if (snapshot.id === session?.id) updateSession(snapshot);
});
flycode.on("agent.status", ({ message }) => {
  if (!session && message) setStatus(message);
});
flycode.on("agents.changed", () => {
  if (needsSetup) createSession().catch(showError);
});

$("composer").addEventListener("submit", (event) => {
  event.preventDefault();
  send();
});
$("stop").addEventListener("click", stop);
$("add-file").addEventListener("click", () => addActiveFile().catch(showError));
$("new-session").addEventListener("click", () => createSession().catch(showError));
prompt.addEventListener("input", resizePrompt);
prompt.addEventListener("keydown", handlePromptKey);

start().catch(showError);
