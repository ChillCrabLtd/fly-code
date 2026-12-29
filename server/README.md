# Fly Code server

One Cloudflare Worker for `flycode.chillcrab.com`: the website and the API that the editor downloads its official extensions from.

| Address                                       | What it is                                                                 | Served by                                            |
| --------------------------------------------- | -------------------------------------------------------------------------- | ---------------------------------------------------- |
| `/`                                           | The website                                                                | Static asset                                         |
| `/oauth/client-metadata.json`                 | Identifies the editor when somebody signs in to an MCP server              | Static asset                                         |
| `/api/v1/extensions.json`                     | The catalog: every extension with its newest version, size and SHA-256 sum | Static asset                                         |
| `/api/v1/icons/<id>.svg`                      | Icons                                                                      | Static asset                                         |
| `/api/v1/archives/<id>/<id>-<version>.tar.gz` | The extensions themselves                                                  | The Worker, from the R2 bucket `fly-code-extensions` |

Paths in the catalog are relative to the catalog. Its `format` only changes when older versions of the editor could not read it any more, and then under a new `/api/v2/`.

## Costs

Static assets are free and without a limit, so the page and the daily look at the catalog cost nothing. The Worker only runs for downloads and only reads one object from R2, which has no fees for traffic. Unknown addresses get the static `404.html` without running it. Workers Cache stays off on purpose: with it, static assets are billed like requests to the Worker.

## Develop

Bun installs the packages and runs the scripts. The tools themselves (`cf`, Vite, Vitest, workerd) run on Node.js 22.19 or later, because `cf` does not support Bun. Everything runs on this computer, and no Cloudflare account is needed.

```sh
bun install
bun run dev            # website and API on http://localhost:5173
bun run test           # Vitest in workerd; `bun test` is another test runner
bun run check          # formatting, lint and types
```

`bun.lock` is the only lockfile, so use `bun add` and `bunx`, never npm or npx. Only packages listed in `package.json` can be imported, and new versions have to be at least 3 days old (`bunfig.toml`).

`cloudflare.config.ts` and the Worker cannot import the same module, because the development server then fails to load it. Names that both need are in `bucket.ts`, which only the configuration and the scripts import.

## Publish extensions

`flycode --build-extensions` writes one folder per extension to `target/extension-server/`:

```text
<id>/extension.json     id, name, description, version, min_app_version, languages, suffixes
<id>/archive.tar.gz
<id>/icon.svg           optional
```

`scripts/publish.ts` checks these folders, uploads the archives and adds them to `public/api/v1/extensions.json`. That file is the record of what is published, so commit it. Only the newest version of each extension is kept. A published version never changes: the script refuses different content for the same version, and the version has to be raised instead.

```sh
bun run publish:local    # to try it with `bun run dev`; do not commit the changed catalog
bun run release          # uploads to R2, then deploys the Worker with the new catalog
bun run prune            # afterwards, deletes the archives of old versions from R2
```

The archives go first and old ones are deleted last, so the catalog never names one that cannot be downloaded. `prune` stops if the published catalog is not the one in this folder.

The bucket and the domain exist since the first release. To set up another account: `bunx cf auth login`, R2 switched on for the account, and `bunx cf r2 buckets create --name fly-code-extensions`. The domain `chillcrab.com` has to be a zone of the same account. The account is set in `cloudflare.config.ts`; the ID is not a secret.
