# Working on Fly Code

Guidance for anyone, human or agent, who changes this repository.

## Setup

1. Install Apple's developer tools, rustup and `cmake` (`brew install cmake`). `rust-toolchain.toml` pins the Rust version, and rustup downloads it.
2. Run `cargo run -p flycode`. The first build compiles about 1,500 dependencies, so it takes a while and needs around 30 GB of free space.

Settings, installed extensions and app data live outside the repository, in `~/.config/flycode` and `~/Library/Application Support/FlyCode`.

## Keep a single build

Build this like an ordinary project and keep **exactly one build**, because memory and disk space are limited. Every other command, profile or feature set adds another set of artifacts, and Cargo never deletes the old ones.

```sh
cargo build -p flycode      # build; also the way to check that code compiles
cargo run -p flycode        # run the app from that same build
```

- Always use these commands as written: the default `dev` profile, default features and one `target/` directory.
- Use `cargo check`, `cargo clippy`, `cargo test`, `--release` or another profile, `--workspace`, `--all-features`, `--all-targets`, `--target` or another toolchain only when explicitly asked.
- Do not change `RUSTFLAGS` or `CARGO_TARGET_DIR`, and do not create extra build directories or worktrees to build in.
- Do not run several builds at once.
- Do not run `cargo clean` unless asked. Rebuilding from scratch takes very long.

## Language and comments

- Write everything in English: code, comments, UI text, documentation and commit messages.
- Comments may only document the function, type, variable or setting they belong to. In Rust that means `///` and `//!`.
- Do not put edit history, TODOs, or links to outside sources in comments. Attribution for third-party code goes in [`NOTICE`](./NOTICE).

## Project principles

- Fly Code is a light, simple native editor: view and edit code, visual git, ACP for agents, and an extension system. Smaller is better.
- No programming language is built in. Languages, their icons and panels all come from extensions.
- GPUI is an external dependency and is not copied into the repository. The extension API and registry stay compatible with the existing ecosystem, so do not rename their identifiers.
- Keep the ACP layer (`acp_thread`, `agent_servers`, `panel_extension`). There is no built-in AI interface; extensions provide it.
- Keep settings few and easy to understand. When unsure about one, leave it in `settings.json` only.
- Themes are clearly black or clearly white, and icons have color.
- Each window holds one project.
- Work directly on `main` and commit in meaningful steps.
- New tests and full test runs are not required. Check changes with the single build and by opening the app.

## Not verified yet

- **Tests:** not fully recompiled, so `cargo test` may fail in some crates.
- **Projects over SSH, WSL and dev containers:** never tried with a real connection.
- **Linux and Windows:** never compiled. The packaging scripts (`script/bundle-*`) have not been run, and the Windows one still needs the missing `auto_update_helper`.
- **ACP agents:** the v1 protocol handshake worked with a real agent. The chat panel still needs to be reopened and checked.

## Known pitfalls

- An action name in `assets/keymaps/*.json` that does not exist breaks keymap loading. After deleting an action, run `script/check-keymaps` and compare with `flycode --dump-all-actions`.
- `NoAction` and `Unbind` in the keymaps are GPUI actions. Neither their names nor their prefix can change.
- WebKit blocks a panel page with a "Deceptive Website" warning when its host resembles a product name, so the panel web view turns that check off.
- Extensions run commands in their own working directory, and the API cannot change it.
- To try the app without touching real data, run `flycode --user-data-dir <temporary directory> <project>`. Do not try git operations on this repository itself.
