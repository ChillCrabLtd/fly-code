# Fly Code Extensions

This directory contains the extensions maintained with Fly Code.

## Structure

Fly Code ships no programming languages in its core. Every language is an extension: a language configuration, a tree-sitter grammar with its queries, and a language server run through the `zed_extension_api` crate.

Languages are the only thing an extension can add. Other keys of `extension.toml`, such as `themes` or `snippets`, are ignored, and an extension without a language, a grammar or a language server cannot be installed.

The `rust`, `typescript`, `python`, `go`, `c-cpp`, `css`, `bash` and `yaml` extensions are standalone Cargo workspaces, so each folder can be installed or published on its own.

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

## Dev Extensions

To work on one of these extensions, open the Extensions page (`cmd-shift-x`), choose **Install Dev Extension** and select its folder. This needs Rust and the `wasm32-wasip2` target (`rustup target add wasm32-wasip2`). After a change, rebuild the extension from the same page.
