# Athelia Code

Athelia Code is a desktop coding assistant built on [OpenCode (Rune)](https://github.com/anomalyco/opencode-rune). This independent fork changes the workspace, conversation and execution views, adds browser-based Athelia account connection, and integrates device-bound model access and usage limits.

**Development preview.** This source snapshot is still undergoing Windows and account integration checks. There is no signed installer or automatic update service. The hosted account, billing and inference services are separate from this repository. Model requests require an Athelia account and a configured service. Local project browsing does not require a model request.

## Windows development build

Use x64 Windows, the Rust toolchain in `rust-toolchain.toml`, Visual Studio 2022 C++ Build Tools with MSVC v143, the Windows SDK, Git and PowerShell. A cold build needs network access for Cargo dependencies and the pinned Zig and Ghostty terminal sources. For a desktop-only development build without a bundled CLI:

```powershell
$env:OPENCODE_RUNE_BUNDLE_CLI = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
cargo build --locked -p opencode-desktop --bin opencode-desktop --no-default-features --features knobs
```

The output is `target/debug/opencode-desktop.exe`. The manual Windows preview workflow names its unsigned artifact `athelia.exe`. The desktop-only build requires a compatible local sidecar for coding sessions. Use disposable workspaces while testing.

Account sign-in defaults to the live same-origin Athelia website, console, API and gateway at `https://openathelia.com`; the OAuth PKCE S256 callback remains an ephemeral `http://127.0.0.1:<port>/athelia/desktop/callback` loopback listener and the managed sidecar remains loopback-only. Isolated tests and local development can override the account origins with `ATHELIA_ACCOUNT_URL` and `ATHELIA_ACCOUNT_WEB_ORIGIN`; invalid overrides fail closed. A build-time `ATHELIA_DEFAULT_ACCOUNT_URL` override is also supported.

## Attribution

The original OpenCode (Rune) code is copyright 2026 Anomaly. Fork modifications are copyright 2026 Open-Athelia contributors. See [LICENSE](LICENSE) for the MIT license and [third-party notices](THIRD_PARTY_NOTICES.md) for component licenses. Both bundled mimalloc source versions retain their respective MIT license files under `vendor/libmimalloc-sys/c_src/mimalloc/`. Upstream names remain in package identifiers and source paths for compatibility. This fork is maintained independently by Open-Athelia.
