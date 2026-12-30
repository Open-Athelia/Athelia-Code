# Prepared attribution addendum: OpenCode CLI 2.4.6 and Bun 1.4.4 runtime

Status: **PREPARED ATTRIBUTION PACK — NOT YET APPLIED / NOT LEGAL CLEARANCE.** This directory is outside `downloads/`; the already-hashed portable preview ZIP (`downloads/athelia-code-windows-x64.zip`, SHA-256 `02d5fd31b2db1b3b62ee32d17e85acb4cbf9bb3841c8f78f5a617d98478496f5`) was not modified.

## 1. OpenCode CLI 2.4.6 (`opencode-cli.exe`)

- Distributed binary: `opencode-cli.exe`, unmodified official npm package `@opencode/cli-windows-x64-baseline@2.4.6` (`package/bin/opencode.exe`), tarball SHA-256 `e116748f5095daa442b74135f20b5cb0e9dc9b836de8d43e7ec19df53cf6ab6f`, binary SHA-256 `8566be1ec04b1f341da0675062cece1d0feb49a02211a75a48f780312d435b6a`.
- Corresponding upstream source: GitHub `anomalyco/opencode` tag `v2.4.6`, commit `9f37636147b5426080bb14cac524cca7ca71f116` (`release: v2.4.6`; parent `9e5fe5ae905e6fe392283fe0f3193be86cc57ce0`, the dev commit recorded in the npm SLSA provenance). The CLI build script and release workflow are byte-identical at both commits.
- License: **MIT**, declared in `package.json` (`"license": "MIT"`) and in the upstream repository `LICENSE`, `Copyright (c) 2025 opencode`. Full text: `OpenCode-CLI-2.4.6-LICENSE.txt`.
- Notice gap: the published npm tarball contains only `package/package.json` and `package/bin/opencode.exe` (plus directories); it has no LICENSE, NOTICE, or README file. The compiled executable also contains no OpenCode copyright/license text string.

## 2. Bun 1.4.4 runtime embedded in `opencode-cli.exe`

Exact build chain (public source evidence):
- Upstream OpenCode `release.yml` at tag `v2.4.6` sets `bun-version: 1.4.4` and, for the CLI build job, `BUN_COMPILE_RELEASE: bun-v1.4.4`.
- `packages/cli/script/build.ts` at that tag resolves the GitHub release `oven-sh/bun` tag `bun-v1.4.4`, downloads `bun-windows-x64-baseline.zip` (Windows x64 baseline target), verifies its `SHASUMS256.txt` entry, and uses the extracted `bun.exe` as Bun compile `executablePath`.
- Exact official release asset: `https://github.com/oven-sh/bun/releases/download/bun-v1.4.4/bun-windows-x64-baseline.zip`, 54,731,686 bytes, SHA-256 `0f20ce6674d4f2dbcc8c5d59fdf99f7ba45f8c3b367e0f5781cbfa30a1c78d99` (matches both the release asset digest and release `SHASUMS256.txt`). The zip contains only `bun-windows-x64-baseline/bun.exe` (115,281,496 bytes, SHA-256 `cb1d8e6564e655e49d30cead359750a1cbbd12f42651caa4b62244d7bd93c244`), whose version resource reports Bun `1.4.4` / Oven and `https://bun.com/docs/project/licensing`.
- Bun source tag: `bun-v1.4.4` -> commit `38afee6c84fcf48c0edb2466aa4b27d287a59c30` (official GitHub tag ref and release metadata).

Official Bun licensing statements (verbatim source saved in `Bun-1.4.4-LICENSE.md`, SHA-256 `362fe32c954ec829240bd7429c53d705eef08c6bfa45ffc2d02005f857cba4dd`):
- "Bun itself is MIT-licensed."
- **JavaScriptCore / WebKit:** Bun statically links JavaScriptCore and WebKit, licensed **LGPL-2**. Bun's license text quotes LGPL-2 §(1) on providing the application in object format or another relink opportunity, points to `https://github.com/oven-sh/WebKit`, and gives relink instructions (`git clone`, `bun sync-webkit-source`, `bun run build:local`). At the `bun-v1.4.4` tag, `scripts/build/deps/webkit.ts` pins `WEBKIT_VERSION = "d6375c72affe0f70222cdcb45012b10f0bf3a9d5"`.
- **Linked libraries:** the official `LICENSE.md` table lists statically linked libraries including boringssl, brotli, libarchive, lol-html, ls-hpack, ls-qpack, lsquic, mimalloc, picohttp, zstd, simdutf, **tinycc (LGPL v2.1)**, uSockets, zlib-ng, c-ares, libicu, libbase64, libuv, libdeflate, libjpeg-turbo, libspng, libwebp, highway, uWebSockets fork, Tigerbeetle I/O code, LLVM libc++abi fallback, and ports used by `bun lint`/`bun fmt`.
- **Polyfills:** acorn, acorn-walk, assert, browserify-zlib, buffer, constants-browserify, crypto-browserify, domain-browser, events, https-browserify, os-browserify, path-browserify, process, punycode, querystring-es3, stream-browserify, stream-http, string_decoder, timers-browserify, tty-browserify, url, util, vm-browserify (all listed as MIT).
- **Additional credits:** esbuild (JS transpiler / Node resolver port) and the name "Bun" credit to @kipply; `docs/project/license.mdx` at the same tag has a slightly different table (adds HdrHistogram_c and sqlite, includes Lightning CSS/Servo credit, omits some `bun lint/fmt` entries present in `LICENSE.md`).

Important attributes of the official Bun license file:
- It is a **113-line summary/index**, not a traditional MIT license text and not a complete third-party license bundle. It contains no "Permission is hereby granted…" MIT text and no copyright line for Bun/Oven; the Bun root `package.json` at that tag has no `license` field. The release ZIP ships no license file at all.
- It links to external license texts for many libraries instead of reproducing them; several links are unpinned (`master`/`main`), so exact versions/texts are not fixed by the license file.

## 3. Attribution texts included in this prepared pack

All files in this directory are verbatim copies from the official sources above (except this prepared addendum):
- `OpenCode-CLI-2.4.6-LICENSE.txt` — upstream OpenCode MIT license, Copyright (c) 2025 opencode.
- `Bun-1.4.4-LICENSE.md` — official Bun tag license statement/index.
- `Bun-1.4.4-docs-license.mdx` — official Bun docs license page at the same tag.
- `LGPL-2.0.txt` — GNU Library General Public License v2 (for JavaScriptCore/WebKit LGPL-2 statement).
- `LGPL-2.1.txt` — GNU Lesser General Public License v2.1 (for tinycc LGPL-2.1 statement).
- `Apache-2.0.txt` — Apache License 2.0 from Bun repo `packages/bun-usockets/LICENSE` (matches `packages/bun-uws/LICENSE`; uSockets/uWebSockets linked libraries).
- `Unlicense.txt` — Unlicense text from Bun repo `src/clap/LICENSE` (not explicitly identified in Bun's license table; included as reference only until linkage is confirmed).

See `../REPORT.md` for exact hashes, unresolved evidence, and the license gates that must close before public redistribution.
