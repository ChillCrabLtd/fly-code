# Fly Code Extensions

This directory contains the official extensions. They are maintained with Fly Code and listed on its Extensions page. Fly Code has no public registry: whoever wants another extension writes it and installs it from a file, a folder or an address.

## Structure

Fly Code ships no programming languages in its core. Every language is an extension: a language configuration, a tree-sitter grammar with its queries, and a language server run through the `zed_extension_api` crate.

Languages are the only thing an extension can add. Other keys of `extension.toml`, such as `themes` or `snippets`, are ignored, and an extension without a language, a grammar or a language server cannot be installed.

An extension can also be only a language server for languages that others provide. [`dependencies`](./dependencies) is one, and its server is a part of the extension: a few files that run on the Node.js of Fly Code, without packages.

Every folder is a Cargo workspace of its own, so it can be copied as the start of a new extension. The exception is `test-extension`, which is only for the tests of Fly Code.

## File icons

A language can bring the icon of its files. State it in the `config.toml` of the language:

```toml
name = "Go"
path_suffixes = ["go"]
icon = { path = "icon.svg", color = { dark = "#4cc5de", light = "#0b7791" } }
```

- `path` is an SVG file in the directory of the language (next to `config.toml`), drawn on a 16x16 canvas.
- `color` is optional. With it, the whole shape is painted in `dark` on dark themes and in `light` on light themes. Without it, the SVG is shown in its own colors, which then have to be readable on both.

All files that match the `path_suffixes` get the icon wherever Fly Code shows file icons. Fly Code's own icons are only used for files without one. If the file is missing or is not an SVG, the language loads without an icon and the log says why. After changing an icon of a dev extension, rebuild it, and restart Fly Code if the old drawing stays.

## Work on an extension

1. Open the Extensions page (`cmd-shift-x`) and choose **Add Extension… → File or Folder…**.
2. Select the folder of the extension. Fly Code builds it and uses it from there. This needs Rust; the `wasm32-wasip2` target and the compiler for grammars are installed when they are missing.
3. After a change, choose **Rebuild** in the row of the extension.

If the extension starts programs, such as `my-server --version`, list them under `[[capabilities]]` in `extension.toml`.

## Share an extension

```sh
flycode --build-extensions path/to/my-language
```

This checks the extension and writes `target/extension-server/my-language/archive.tar.gz` below the current directory. Others can install that file, or its address if you host it: **Add Extension… → Address…** takes an `https` address of a `.tar.gz`. Fly Code remembers the address, and **Update** fetches it again. A folder inside of the archive is fine, but an archive with only the source code is not.

Before anything is installed, Fly Code shows its name, ID, version, languages and source. An extension with the ID of an official one takes its place, so choose another ID.

## Release the official extensions

```sh
cargo build -p flycode
target/debug/flycode --build-extensions          # everything that has changed
target/debug/flycode --build-extensions swift    # only this one
```

The build checks the manifest, loads every grammar and compiles every query. Extensions that did not change since the last build are skipped, and so are versions that are already published. Equal sources give equal archives as long as the Rust toolchain is the same.

A published version never changes. Raise `version` in both `extension.toml` and `Cargo.toml` when you change an extension. [`server/README.md`](../server/README.md) describes how to try the result locally and how to publish it.
