# Fly Code server

One Cloudflare Worker for `flycode.chillcrab.com`: the website and the API that the editor downloads its official extensions from.

| Address                                       | What it is                                                                           | Served by                                            |
| --------------------------------------------- | ------------------------------------------------------------------------------------ | ---------------------------------------------------- |
| `/`                                           | The website                                                                          | Static asset                                         |
| `/oauth/client-metadata.json`                 | Identifies the editor when somebody signs in to an MCP server                        | Static asset                                         |
| `/api/v1/extensions.json`                     | The catalog: every extension with all its published versions, sizes and SHA-256 sums | Static asset                                         |
| `/api/v1/icons/<id>.svg`                      | Icons                                                                                | Static asset                                         |
| `/api/v1/archives/<id>/<id>-<version>.tar.gz` | The extensions themselves                                                            | The Worker, from the R2 bucket `fly-code-extensions` |

Paths in the catalog are relative to the catalog. Its `format` only changes when older versions of the editor could not read it any more, and then under a new `/api/v2/`.

## Costs

Static assets are free and without a limit, so the page and the daily look at the catalog cost nothing. The Worker only runs for downloads and only reads one object from R2, which has no fees for traffic. Unknown addresses get the static `404.html` without running it. Workers Cache stays off on purpose: with it, static assets are billed like requests to the Worker.

## Develop

Needs Node.js 22.19 or later. Everything runs on this computer, and no Cloudflare account is needed.

```sh
npm install
npm run dev            # website and API on http://localhost:5173
npm test
npm run check          # formatting, lint and types
```

`cloudflare.config.ts` and the Worker cannot import the same module, because the development server then fails to load it. Names that both need are in `bucket.ts`, which only the configuration and the scripts import.

## Publish extensions

`flycode --build-extensions` writes one folder per extension to `target/extension-server/`:

```text
<id>/extension.json     id, name, description, version, min_app_version, languages, suffixes
<id>/archive.tar.gz
<id>/icon.svg           optional
```

`scripts/publish.ts` checks these folders, uploads the archives and adds them to `public/api/v1/extensions.json`. That file is the record of everything that was ever published, so commit it. A published version never changes: the script refuses different content for the same version, and the version has to be raised instead.

```sh
npm run publish:local    # to try it with `npm run dev`; do not commit the changed catalog
npm run release          # uploads to R2, then deploys the Worker with the new catalog
```

The archives go first, so the catalog never names one that cannot be downloaded.

Once before the first release: `npx cf auth login`, R2 switched on for the account, and `npx cf r2 buckets create --name fly-code-extensions`. The domain `chillcrab.com` has to be a zone of the same account.
