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
- Do not run `cargo clean` unless asked. Rebuilding from scratch takes very long.

## Language and comments

- Write everything in English: code, comments, UI text, documentation and commit messages.
- Comments may only document the function, type, variable or setting they belong to. In Rust that means `///` and `//!`.
- Do not put edit history, TODOs, or links to outside sources in comments. Attribution for third-party code goes in [`NOTICE`](./NOTICE).

## Project principles

- Fly Code is a light, simple native editor: view and edit code, visual git, ACP for agents, and an extension system. Smaller is better.
- No programming language is built in. Languages and their icons come from extensions, which support nothing else: no themes, snippets, debug adapters, MCP servers or panels.
- GPUI is an external dependency and is not copied into the repository. The extension API and registry stay compatible with the existing ecosystem, so do not rename their identifiers.
- Agents only work over ACP (`agent_servers`, `acp_thread`), in the built-in `agent_panel`. It is not tied to any agent.
- Keep settings few and easy to understand. When unsure about one, leave it in `settings.json` only.
- Themes are clearly black or clearly white, and icons have color.
- Each window holds one project.
- Work only on `main` and never create another branch. Commit and push once a change is meaningful and substantial, not after every small edit.
- New tests and full test runs are not required. Check changes with the single build and by opening the app.

## Not verified yet

- **Tests:** not fully recompiled, so `cargo test` may fail in some crates.
- **Projects over SSH, WSL and dev containers:** never tried with a real connection.
- **Linux and Windows:** never compiled. The packaging scripts (`script/bundle-*`) have not been run, and the Windows one still needs the missing `auto_update_helper`.
- **ACP agents:** the agent panel still needs a full conversation with a real agent.

## Known pitfalls

- An action name in `assets/keymaps/*.json` that does not exist breaks keymap loading. After deleting an action, run `script/check-keymaps` and compare with `flycode --dump-all-actions`.
- `NoAction` and `Unbind` in the keymaps are GPUI actions. Neither their names nor their prefix can change.
- Extensions run commands in their own working directory, and the API cannot change it.
- To try the app without touching real data, run `flycode --user-data-dir <temporary directory> <project>`. Do not try git operations on this repository itself.
