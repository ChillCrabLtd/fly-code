# Fly Code

Fly Code is a light, simple native editor made for the way people write code today: a minimal IDE for viewing and editing code, with visual git and built-in ACP (Agent Client Protocol) tooling for agents.

## Features

- **Editor:** multi-buffers, project search, file tree, outline, terminal, tasks and a debugger (DAP).
- **Visual git:** commit graph, line-by-line staging, editable diffs, interactive rebase, stashes, worktrees, submodules, Git Flow and LFS.
- **Extensions (WASM):** languages, grammars, language servers, icon themes, snippets, debug adapters and custom panels.
- **ACP for agents:** Fly Code runs the agent and holds the session, and extensions provide the interface.
- **Small and private:** no account and no telemetry. Two built-in themes: Fly Code Dark and Fly Code Light.

## Window layout

Three buttons at the top right of the title bar show or hide each area:

| Area | Contents |
| --- | --- |
| Left | Project panel, Outline and Git |
| Bottom | Terminal (including build and task output) and Debugger |
| Right | Extension panels |

The buttons for individual panels are in the status bar. Each window holds one project; open another with File → Open Recent or by clicking the project name in the title bar.

**Settings** has 9 pages with the most used options: General, Appearance, Editor, Files & Search, Languages, Terminal, Git, Keymap and Agents. Everything else is set in `settings.json`, and every page has a button that opens this file.

## Git

Click the **Git icon in the status bar** (bottom left, or press ⌃⇧G). The repository sidebar opens on the left, and commits or changes open in a tab in the center. Git always follows the repository that contains the open folder.

- **Sidebar:** two pages, Local Changes (⌘1) and All Commits (⌘2), followed by branches, remotes, tags, stashes, worktrees and submodules. Click to go to a commit, double-click to check out, right-click for a menu.
- **All Commits:** the commit graph with branch and tag labels and stashes. Details of the selected commit are below it, in the Commit, Changes and File Tree tabs. ⌘D shows or hides them, and ⌘F finds a commit.
- **Local Changes:** the Unstaged and Staged lists, the diff of the selected file and the message box. Double-click, Enter or Space stages or unstages a file. Unstaged diffs can be edited directly, and edits are saved to the file automatically.
- **Toolbar:** Fetch, Pull, Push (with the number of unsynced commits), Stash, the branch switcher, and the Branch, Open in and View menus. View chooses columns, shows lost commits and opens statistics.
- **Branch and tag menu:** checkout, merge, rebase, create branch, push, set upstream, rename, and delete locally or on the remote.
- **Commit menu:** view the diff, browse files at that commit, checkout, create a branch or tag, cherry-pick, revert, rebase, reset, interactive rebase and save as a patch.
- **Line-by-line staging:** select lines in the editor or a diff, right-click, then choose "Stage Selected Lines" or "Unstage Selected Lines".
- **Recovering commits:** **Lost Commits** in the View menu shows commits that no branch or tag points to. Right-click one and choose "Create Branch Here…".
- **Comparing with the base branch:** `git panel: show branch changes` lists the files changed on the current branch.
- **Patches:** "Apply Patch…" in the Branch menu, or `git: apply patch`, brings the changes in a patch file into the working copy. If any part does not apply, no file is changed.
- **Images:** click a changed image to see both versions side by side.
- **Git Flow:** start and finish features, releases and hotfixes without installing `git-flow`.
- **Git LFS:** track and untrack patterns, pull, prune, and install into the repository. Requires `git-lfs`.
- **Conflicts:** a bar for the merge, rebase, cherry-pick or revert in progress offers Continue, Skip and Abort. Conflicts are resolved in the editor.

Anything that deletes or discards work (hard reset, deleting a branch, tag, stash, worktree or remote, abort) asks for confirmation first.

## Build and run (macOS)

You need Apple's developer tools, Rust (rustup) and `cmake` (`brew install cmake`).

```sh
cargo build -p flycode      # build
cargo run -p flycode        # build and run
```

Settings and data are stored in:

- `~/.config/flycode/` (settings.json, keymap.json)
- `~/Library/Application Support/FlyCode/` (extensions, language servers, database)

## Agents over ACP

Declare an agent in `~/.config/flycode/settings.json`, or install one from the registry with `flycode: acp registry` in the command palette (`cmd-shift-p`):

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

An agent's interface is an HTML page inside an extension. [`extensions/PANELS.md`](./extensions/PANELS.md) explains how to write one. The repository includes a [sample chat panel](./extensions/antigravity): install it as a dev extension, then open it with its status bar button or `extension panel: toggle`.

## Languages

The core includes only the languages the editor itself needs: JSON/JSONC, Markdown, Diff, Git Commit and Regex. Every programming language is an extension. The [`extensions/`](./extensions) directory includes:

| Extension | Languages | Language server |
| --- | --- | --- |
| `rust` | Rust | rust-analyzer (from PATH, otherwise downloaded) |
| `typescript` | TypeScript, TSX, JavaScript, JSDoc | vtsls (npm) |
| `python` | Python | basedpyright (npm) |
| `go` | Go, go.mod, go.work | gopls (must be in PATH) |
| `c-cpp` | C, C++ | clangd (from PATH, otherwise downloaded) |
| `css` | CSS | vscode-css-language-server (npm) |
| `bash` | Shell Script, .env | bash-language-server (npm) |
| `yaml` | YAML | yaml-language-server (npm) |

Install these as dev extensions. This requires Rust and the `wasm32-wasip2` target (`rustup target add wasm32-wasip2`):

1. Open the Extensions page (`cmd-shift-x`) → **Install Dev Extension**, or run `flycode: install dev extension`.
2. Choose a directory, for example `extensions/rust`.

Install other languages (Swift, Ruby, PHP, Elixir…) from the Extensions page.

## Names

| What | Name |
| --- | --- |
| Per-project configuration | the `.flycode/` directory (`settings.json`, `tasks.json`, `debug.json`) |
| Commands and key bindings | `flycode: …` in the command palette, `flycode::…` in the keymap |
| Task variables | `$FLYCODE_FILE`, `$FLYCODE_WORKTREE_ROOT`, `$FLYCODE_SYMBOL`… |
| Links that open the app | `flycode://file/…`, `flycode://settings/…` |

## Current limitations

- Linux and Windows builds have not been compiled or tested, and the packaging scripts (`script/bundle-*`) have not been run.
- Extension panels only work on macOS and cannot reopen an earlier session after the app restarts. Forms sent by an agent are declined automatically.
- Language extensions do not yet offer task variables from `cargo metadata`, a virtualenv or toolchain picker for Python, or colored completion labels.
- Git: merge commits cannot be saved as patches, interactive rebase does not accept a range that contains merge commits, and images stored in Git LFS have no diff view. Merge, rebase, cherry-pick, revert, submodules, Git Flow, LFS and patches do not work yet in projects opened over SSH.
- Projects over SSH: debug builds compile the remote program themselves. Release builds need a `remote_server` file in the data directory; the app shows the exact path.

## License

GPL-3.0-or-later, with some components under Apache-2.0. See [`LICENSE-GPL`](./LICENSE-GPL), [`LICENSE-APACHE`](./LICENSE-APACHE) and [`NOTICE`](./NOTICE).
