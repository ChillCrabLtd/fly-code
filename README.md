# Fly Code

Fly Code is a light, simple native editor made for the way people write code today: a minimal IDE for viewing and editing code, with visual git and built-in ACP (Agent Client Protocol) tooling for agents.

![The commit graph, with an agent on the right that asks for permission to edit a file](./assets/readme/screenshot.png)

## Features

- **Editor:** multi-buffers, project search, file tree, outline, terminal, tasks and a debugger (DAP).
- **Visual git:** commit graph, line-by-line staging, editable diffs, interactive rebase, stashes, worktrees, submodules, Git Flow and LFS.
- **Languages as extensions (WASM):** syntax, file icon, tasks and language server, for 15 official ones and your own.
- **ACP for agents:** Fly Code runs the agent, holds the session and shows it in a built-in panel. One manager covers agents, MCP servers, skills and instruction files, for the project and for all projects.
- **Small and private:** no account and no telemetry. Two built-in themes: Fly Code Dark and Fly Code Light.

## Window layout

Three buttons at the top right of the title bar show or hide each area:

| Area | Contents |
| --- | --- |
| Left | Project panel, Outline and Git |
| Bottom | Terminal (including build and task output) and Debugger |
| Right | Agent panel |

Buttons at the top of an area switch between its panels, and the one next to them on the left opens the project search. The status bar only shows state: problems, the position in the file, the language and what your agents are doing. Each window holds one project; open another with File → Open Recent or by clicking the project name in the title bar.

**Settings** has 9 pages with the most used options: General, Appearance, Editor, Files & Search, Languages, Terminal, Git, Keymap and Agents. Everything else is set in `settings.json`, and every page has a button that opens this file.

## Git

Click the **Git icon above the sidebar** (top left, or press ⌃⇧G). The repository sidebar opens on the left, and commits or changes open in a tab in the center. Git always follows the repository that contains the open folder.

- **Sidebar:** two pages, Local Changes (⌘1) and All Commits (⌘2), followed by branches, remotes, tags, stashes, worktrees and submodules. Click to go to a commit, double-click to check out, right-click for a menu.
- **All Commits:** the commit graph with branch and tag labels and stashes. Details of the selected commit are below it, in the Commit, Changes and File Tree tabs. ⌘D shows or hides them, and ⌘F finds a commit.
- **Local Changes:** the Unstaged and Staged lists, the diff of the selected file and the message box. Double-click, Enter or Space stages or unstages a file. Unstaged diffs can be edited directly, and edits are saved to the file automatically. A file with a new name is shown as one renamed file. The arrow next to Commit offers to push right away, to sign off and to skip hooks once.
- **Toolbar:** Fetch, Pull, Push (with the number of unsynced commits) and Stash, with more options behind the arrows next to them, and the Branch, Open in and View menus. View chooses columns, shows lost commits and opens statistics.
- **Branch and tag menu:** checkout, merge, rebase, create branch, push, set upstream, rename, and delete locally or on the remote.
- **Commit menu:** view the diff, browse files at that commit, checkout, create a branch or tag, cherry-pick, revert, rebase, reset, interactive rebase, save as a patch, and undo the last commit.
- **Line-by-line staging:** select lines in the editor or a diff, right-click, then choose "Stage Selected Lines" or "Unstage Selected Lines".
- **Recovering commits:** **Lost Commits** in the View menu shows commits that no branch or tag points to. Right-click one and choose "Create Branch Here…".
- **Comparing with a branch or tag:** "Changes Since “name”" in its menu, or "Compare with Branch…" in the Branch menu, shows everything that has changed since both diverged. If they have several commits in common, choose which one to compare with.
- **Patches:** "Apply Patch…" in the Branch menu, or `git: apply patch`, brings the changes in a patch file into the working copy. If any part does not apply, no file is changed.
- **Images:** click a changed image to see both versions side by side.
- **Git Flow:** start and finish features, releases and hotfixes without installing `git-flow`.
- **Git LFS:** track and untrack patterns, pull, prune, and install into the repository. Requires `git-lfs`.
- **Conflicts:** a bar for the merge, rebase, cherry-pick or revert in progress offers Continue, Skip and Abort. Conflicts are resolved in the editor.

Anything that deletes or discards work (hard reset, deleting a branch, tag, stash, worktree or remote, abort) asks for confirmation first.

## Build and run (macOS)

You need Apple's developer tools, the latest stable Rust (rustup) and `cmake` (`brew install cmake`).

```sh
cargo build -p flycode      # build
cargo run -p flycode        # build and run
```

Settings and data are stored in:

- `~/.config/flycode/` (settings.json, keymap.json)
- `~/Library/Application Support/FlyCode/` (extensions, language servers, database)

## Agents over ACP

Open the **agent manager** with `cmd-alt-a` (`agent manager: open` in the command palette) to install an agent from the registry or to add your own. Your own agents are stored in `~/.config/flycode/settings.json`:

```json
{
  "agent_servers": {
    "My Agent": {
      "type": "custom",
      "command": "my-agent",
      "args": ["acp"]
    }
  }
}
```

If the agent's command is not in `PATH`, use its full path.

Open the agent panel with the right button of the title bar or `cmd-shift-a`. Choose an agent at the top left, and work in one or more sessions with it. The panel shows the agent's messages, plan, file changes and command output, and asks you before the agent does something that needs permission. The `+` menu below the message attaches files and lists the agent's commands. The button next to the session's options sums up the MCP servers and skills that the agent has to work with.

The agent manager has four pages (`cmd-1` to `cmd-4`). What belongs to the project and what belongs to every project is listed separately:

- **Agents:** installed agents with their version, and the registry to install more from.
- **MCP Servers:** servers that run a command or are reached by URL, with their status, tools and errors. They are stored under `context_servers`, in `.flycode/settings.json` for the project or in your own settings. Fly Code passes the servers that are on to an agent when a session starts, so a change needs a new session. Agents that do not support servers by URL do not get those.
- **Skills:** folders with a `SKILL.md` that starts with a `name` and a `description`. Fly Code creates them in `.agents/skills` and lists those in the `skills` folder of any other dot directory. Agents read these folders themselves, and each agent decides which ones.
- **Instructions:** `AGENTS.md` and the files that other agents use for the same purpose. Agents read these by themselves too.

## Languages

The core includes only the languages the editor itself needs: JSON/JSONC, Markdown, Diff, Git Commit and Regex. Every programming language is an extension. Install the ones you use on the **Extensions page** (`cmd-shift-x`), or accept the offer when you open a file of a language that is not installed yet. These are maintained in the [`extensions/`](./extensions) directory:

| Extension | Languages | Language server |
| --- | --- | --- |
| `bash` | Shell Script, .env | bash-language-server (npm) |
| `c-cpp` | C, C++ | clangd (from PATH, otherwise downloaded) |
| `css` | CSS | vscode-css-language-server (npm) |
| `dependencies` | Cargo.toml, package.json, pyproject.toml, go.mod, Package.swift | Its own, which shows the dependencies that have a newer version |
| `glsl` | GLSL | glsl_analyzer (from PATH, otherwise downloaded) |
| `go` | Go, go.mod, go.work | gopls (must be in PATH) |
| `html` | HTML | vscode-html-language-server (npm) |
| `java` | Java | Eclipse JDT language server (from PATH, otherwise downloaded; needs Java 21 or later) |
| `kotlin` | Kotlin | Kotlin LSP (from PATH, otherwise downloaded, about 370 MB) |
| `proto` | Protocol Buffers | Buf or Protols (from PATH, otherwise downloaded), protobuf-language-server (must be in PATH) |
| `python` | Python | basedpyright (npm) |
| `rust` | Rust | rust-analyzer (from PATH, otherwise downloaded) |
| `sql` | SQL | sqls (from PATH, otherwise downloaded) |
| `swift` | Swift | SourceKit-LSP (comes with the Swift toolchain) |
| `toml` | TOML | Tombi (from PATH, otherwise downloaded) |
| `typescript` | TypeScript, TSX, JavaScript, JSDoc | vtsls (npm) |
| `yaml` | YAML | yaml-language-server (npm) |

They are downloaded from the project's own server when you install them, and updated quietly once a day. Fly Code checks the size and the SHA-256 sum of every extension, and its requests carry no personal data and no identifiers. Language servers that an extension downloads come from their own projects, over an encrypted connection but without such a check. The `dependencies` extension asks the public registry of each package for its newest version, but not for packages that your settings assign to a private one.

For another language, write an extension or get one from somebody you trust. **Add Extension…** on the same page takes an archive (`.tar.gz`), a folder that Fly Code builds first, or an `https` address. [`extensions/README.md`](./extensions/README.md) describes how to write one.

## What Fly Code contacts

Fly Code has no telemetry, sends no crash reports and does not look for updates of itself. These are the servers that it contacts without being asked each time:

| Server | When | What it learns |
| --- | --- | --- |
| `flycode.chillcrab.com` | Once a day, and when you install an extension | Which extension is downloaded |
| `cdn.agentclientprotocol.com`, `raw.githubusercontent.com` | When an agent from the registry is set up, and in the agent manager | Nothing |
| The host of the repository, such as `github.com`, and the picture service that it uses | When commits are shown, for pictures of their authors | The email address of the author or the commit |
| `registry.npmjs.org`, `api.github.com`, `github.com` and `nodejs.org` | When a language server, a formatter or an agent is missing or outdated | Which program is downloaded |
| Hosts that a Markdown file names | When its preview shows images | That the image was loaded |

Every server also sees your network address and, except for the first one, the version of Fly Code and your operating system. Programs that you add, such as agents, MCP servers and language servers, make their own connections.

## Names

| What | Name |
| --- | --- |
| Per-project configuration | the `.flycode/` directory (`settings.json`, `tasks.json`, `debug.json`) |
| Commands and key bindings | `flycode: …` in the command palette, `flycode::…` in the keymap |
| Task variables | `$FLYCODE_FILE`, `$FLYCODE_WORKTREE_ROOT`, `$FLYCODE_SYMBOL`… |
| Links that open the app | `flycode://file/…`, `flycode://settings/…` |

## Current limitations

- Linux and Windows builds have not been compiled or tested, and the packaging scripts (`script/bundle-*`) have not been run.
- Language extensions do not yet offer task variables from `cargo metadata`, a virtualenv or toolchain picker for Python, or colored completion labels.
- Git: merge commits cannot be saved as patches, interactive rebase does not accept a range that contains merge commits, and images stored in Git LFS have no diff view. Merge, rebase, cherry-pick, revert, submodules, Git Flow, LFS and patches do not work yet in projects opened over SSH.
- Skills and instruction files of projects opened over SSH are not listed, because agents read them on the remote computer.
- Signing in to an MCP server in the agent manager lets Fly Code list its tools. The agent still signs in by itself.
- Projects over SSH: debug builds compile the remote program themselves. Release builds need a `remote_server` file in the data directory; the app shows the exact path.

## License

GPL-3.0-or-later, with some components under Apache-2.0. See [`LICENSE-GPL`](./LICENSE-GPL), [`LICENSE-APACHE`](./LICENSE-APACHE) and [`NOTICE`](./NOTICE).
