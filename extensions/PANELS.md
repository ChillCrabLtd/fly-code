# Extension panels

An extension can add its own panels to the right dock, which is reserved for extensions. A panel is an HTML page inside the extension, and it talks to the editor through `window.flycode`. No Rust code is needed: an extension with only a manifest and a page works.

[This extension](./antigravity) is a complete example: a chat panel for an ACP agent.

Panels work on macOS only for now. On other platforms the panel is meant to say that it cannot be displayed, but Linux and Windows have not been built or tested.

## Manifest

```toml
[panels.chat]
title = "My Agent"
icon = "sparkle"
entry = "panel/index.html"
agents = ["my-agent"]
```

| Key | Meaning |
| --- | --- |
| `title` | Name of the panel, shown in the tooltip of its status bar button. |
| `icon` | Optional. Name of one of the editor's icons (a file name in `assets/icons`, without `.svg`). |
| `entry` | The page. It must be in a directory of its own, because the page can load every file in that directory and nothing outside of it. |
| `agents` | IDs of the agents that the page may run. Leave it out if the page does not use agents. |

The panel is identified by `<extension id>/<panel id>`, for example `my-extension/chat`. Users can hide its button in the status bar:

```json
{
  "extension_panels": {
    "my-extension/chat": { "button": false }
  }
}
```

The action `extension_panel::Toggle` shows and focuses a panel, and can be bound to a key:

```json
{ "bindings": { "cmd-shift-a": ["extension_panel::Toggle", { "panel": "my-extension/chat" }] } }
```

## The page

- Scripts must be files. The content security policy blocks inline scripts, `eval` and every network request.
- Links to `http`, `https` and `mailto` addresses open outside of the editor. Every other navigation is refused.
- The page loads when the panel is first shown, and again when the extension is reloaded. Reloading the extension also ends its sessions.
- Safari's web inspector can be attached to it from Safari's Develop menu.

The colors and fonts of the current theme are CSS variables on the root element, and `data-appearance` is `light` or `dark`:

`--flycode-background`, `--flycode-editor-background`, `--flycode-element-background`, `--flycode-element-hover`, `--flycode-border`, `--flycode-border-focused`, `--flycode-text`, `--flycode-text-muted`, `--flycode-text-accent`, `--flycode-error`, `--flycode-warning`, `--flycode-success`, `--flycode-created`, `--flycode-deleted`, `--flycode-font-family`, `--flycode-font-size`, `--flycode-buffer-font-family`, `--flycode-buffer-font-size`.

## `window.flycode`

```js
const session = await flycode.request("session.create", { agent: "my-agent" });
const stop = flycode.on("session.updated", (update) => render(update));
await flycode.request("session.prompt", { session: session.id, text: "Hello" });
```

`request` rejects with an error that has a `code`, a `message` and sometimes `data`.

### Methods

| Method | Parameters | Result |
| --- | --- | --- |
| `agents.list` | | `{ agents: [{ id, name }] }`: the declared agents that the user has set up |
| `agents.openRegistry` | | Opens the ACP registry, where agents are installed |
| `agent.authenticate` | `agent`, `method` | Signs in with one of the `authMethods` of an `authRequired` error |
| `session.create` | `agent` | A session |
| `session.list` | | `{ sessions }`: the panel's open sessions. WebKit reloads a page that crashed, and the page can find its sessions again with this |
| `session.prompt` | `session`, `text`, `files` | `{ stopReason }` when the agent has finished |
| `session.cancel` | `session` | |
| `session.close` | `session` | |
| `session.respondToPermission` | `session`, `permission`, `option` | |
| `session.setConfigOption` | `session`, `option`, `value` | |
| `workspace.activeFile` | | `{ path }` of the file in the active editor |
| `workspace.openFile` | `path`, `line` | Opens a file of the project. Lines count from 1 |

`files` and `path` are absolute paths, and have to be inside of the project.

### Events

| Event | Payload |
| --- | --- |
| `session.updated` | The state of a session, with only the entries that changed |
| `agent.status` | `{ agent, message }` while an agent is being downloaded or started |
| `agents.changed` | None. Call `agents.list` again |

The JSON of sessions and their entries is built in [`session_snapshot.rs`](../crates/panel_extension/src/session_snapshot.rs).

### Error codes

`authRequired`, `notAllowed` (the manifest does not declare the agent), `notConfigured` (the agent is not in the `agent_servers` setting), `noProject`, `unknownSession`, `invalidParams`, `unknownMethod`, `failed`.

## What the page cannot do

The editor runs the agent, not the page. A page cannot start other programs, read files or reach the network by itself. It can only run agents that its manifest declares and that the user has added to `agent_servers`. The agent's own tools are not limited by this: they ask for permission as the agent decides, and the page answers through `session.respondToPermission`. Install only panels that you trust with that.
