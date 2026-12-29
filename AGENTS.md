# Working on Fly Code

Guidance for anyone, human or agent, who changes this repository.

## Setup

1. Install Apple's developer tools, rustup and `cmake` (`brew install cmake`). The Rust version is not pinned: builds use the machine's default toolchain, normally the latest stable. Do not add a `rust-toolchain.toml`.
2. Run `cargo run -p flycode`. The first build compiles about 900 crates and produces around 14 GB in `target/`. On macOS it needs full Xcode with the Metal Toolchain component, selected with `xcode-select`.

Settings, installed extensions and app data live outside the repository, in `~/.config/flycode` and `~/Library/Application Support/FlyCode`.

## Keep a single build

Build this like an ordinary project and keep **exactly one build**, because memory and disk space are limited. Every other command, profile or feature set adds another set of artifacts, and Cargo never deletes the old ones.

```sh
cargo build -p flycode      # build; also the way to check that code compiles
cargo run -p flycode        # run the app from that same build
```

- Always use these commands as written: the default `dev` profile, default features and one `target/` directory.
- Use `cargo check`, `cargo clippy`, `cargo test`, `--release` or another profile, `--workspace`, `--all-features`, `--all-targets`, `--target` or a toolchain other than the default only when explicitly asked.
- Do not change `RUSTFLAGS` or `CARGO_TARGET_DIR`, and do not create extra build directories or worktrees to build in.
- Do not run several builds at once.
- `target/debug/flycode --build-extensions [ids]` builds the official extensions with the app that is already compiled. It starts its own small `cargo` builds for WebAssembly, which share `target/extension-build` with the WASI SDK that it downloads once (about 600 MB). The result is in `target/extension-server`, and unchanged extensions are skipped.
- Do not run `cargo clean` unless asked. Rebuilding from scratch takes very long.

## Language and comments

- Write everything in English: code, comments, UI text, documentation and commit messages.
- Comments may only document the function, type, variable or setting they belong to. In Rust that means `///` and `//!`.
- Do not put edit history, TODOs, or links to outside sources in comments. Attribution for third-party code goes in [`NOTICE`](./NOTICE).

## Project principles

- Fly Code is a light, simple native editor: view and edit code, visual git, ACP for agents, and an extension system. Smaller is better.
- No programming language is built in. Languages and their icons come from extensions, which support nothing else: no themes, snippets, debug adapters, MCP servers or panels.
- GPUI is an external dependency and is not copied into the repository. The extension API and `extension.toml` stay compatible with the existing ecosystem, so do not rename their identifiers.
- There is no public registry of extensions. The Extensions page lists the official ones of this repository, which the app downloads from the project's own server, and the ones that people add themselves from a file, a folder or an address. Nothing is bundled with the app.
- Archives and addresses from outside are untrusted: `extension_host` limits and checks them before anything is installed, and the user has to agree first.
- Nothing of a project runs before the user trusts it. Code that starts a program in the folder of a project asks `TrustedWorktrees::can_run_programs` first, also for programs that the user has set up, and git commands go through `GitBinary`, which switches off what the configuration of an untrusted repository names (`git/src/restricted.rs`).
- Text from an agent is untrusted: links only open files and web pages, remote images are not loaded, and permission questions show the real paths and command.
- Agents only work over ACP (`agent_servers`, `acp_thread`), in the built-in `agent_panel`. It is not tied to any agent.
- `agent_manager` is the only place to manage agents, MCP servers, skills and instruction files. Fly Code passes MCP servers to an agent when a session starts, while agents read skills and instructions from the disk by themselves, so the interface must not suggest that it can switch those off.
- Keep settings few and easy to understand. When unsure about one, leave it in `settings.json` only.
- Themes are clearly black or clearly white, and icons have color.
- Files of a known project show its official logo from `assets/icons/logos`, never a drawing of our own. If a logo cannot be seen on a dark background, `<name>-dark.svg` replaces it there. Without an official SVG, use a general icon.
- Text has one scale: 12 px for rows, trees, tabs, menus and tooltips, 13 px for reading text and dialogs, `buffer_font_size` for code, and one pixel less for code inside git panes.
- Trees show their levels with the same indentation and guide lines everywhere.
- The status bar only shows state. Buttons that switch panels are at the top of their dock, and the title bar shows and hides the docks.
- Each window holds one project.
- Work only on `main` and never create another branch. Commit and push once a change is meaningful and substantial, not after every small edit.
- New tests and full test runs are not required. Check changes with the single build and by opening the app.

## Server

`server/` is a separate TypeScript project with its own [`README.md`](./server/README.md): one Cloudflare Worker for the website and the API that official extensions are downloaded from. It uses Bun, not npm, and the `cf` command line, not Wrangler. `bun run check` and `bun run test` are quick, so run both after every change there. Deploy only when explicitly asked.

## Not verified yet

- **Tests:** not fully recompiled, so `cargo test` may fail in some crates.
- **Projects over SSH, WSL and dev containers:** never tried with a real connection.
- **Linux and Windows:** never compiled. The packaging scripts (`script/bundle-*`) have not been run, and the Windows one still needs the missing `auto_update_helper`.
- **ACP agents:** the agent panel still needs a full conversation with a real agent.
- **System notifications:** never seen on screen. They are off outside an app bundle, as with `cargo run`, and macOS refused them for an ad-hoc signed test bundle.

## Known pitfalls

- An action name in `assets/keymaps/*.json` that does not exist breaks keymap loading. After deleting an action, run `script/check-keymaps` and compare with `flycode --dump-all-actions`.
- `NoAction` and `Unbind` in the keymaps are GPUI actions. Neither their names nor their prefix can change.
- `extension_host` finds the server under `FLYCODE_EXTENSION_SERVER` if that is set, for example `http://127.0.0.1:5173/api/v1/` with `npm run dev`. Plain HTTP only works for this computer.
- A published version of an official extension never changes. After changing one, raise `version` in `extension.toml` and `Cargo.toml`, also when a newer Rust toolchain gives another archive.
- Extensions can only run commands that `[[capabilities]]` in their `extension.toml` allows.
- Extensions run commands in their own working directory, and the API cannot change it.
- To try the app without touching real data, run `flycode --user-data-dir <temporary directory> <project>`. Do not try git operations on this repository itself.
