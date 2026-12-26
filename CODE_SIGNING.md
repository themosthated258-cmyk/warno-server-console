# Code Signing Policy / 代码签名与隐私政策

## Code Signing Attribution

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

> Note: Code signing integration is configured via GitHub Actions (`.github/workflows/release.yml`) and activates automatically once the SignPath Foundation open-source certificate application is approved.

## Scope of Signed Artifacts

- **Signed Binary**: `warno-tools-windows-x86_64.exe` (Windows game data extraction and publishing CLI tool).
- **Unsigned Linux Binary**: `warno-linux-x86_64-musl` (statically linked Linux server binary, distributed with `SHA256SUMS.txt` and GitHub Build Provenance Attestations).
- **Build Provenance**: All official release binaries are built exclusively from public source code on GitHub-hosted CI runners (`.github/workflows/release.yml`). Locally compiled binaries are never submitted for official release signing.

## Roles & Governance

- **Maintainers / Approvers**: Repository owner (`@themosthated258-cmyk`).
- **Source Integrity**: Commits to `main` are verified by CI (`.github/workflows/ci.yml`: frontend typecheck + unit tests, Rust `rustfmt`, `clippy -D warnings`, and workspace unit tests). Multi-factor authentication (MFA) is enforced on maintainer accounts.

## Privacy Policy / 隐私声明

WARNO Server Console (`warno` & `warno-tools`) is a self-hosted, open-source game server administration and data extraction toolkit:

1. **No Telemetry or Tracking**: Neither `warno` nor `warno-tools.exe` collects usage analytics, crash telemetry, hardware fingerprints, or personal information.
2. **Local-Only Extraction by Default**: `warno-tools.exe` reads local WARNO game installation files strictly from the path specified by the user and writes extracted JSON/WebP assets to the user-specified output directory.
3. **Explicit Network Connections Only**:
   - `warno-tools.exe` performs network requests **only** when the user explicitly supplies `--push <URL>` to upload extracted metadata to their own self-hosted `warno-web` instance.
   - `warno-web` connects only to the administrator's configured `warno-agent` nodes, optional public static game data feeds (`warno-data`), and optional Steam Web API (only if the server operator explicitly configures `STEAM_API_KEY`).
4. **No Malware / PUP**: The project contains 100% open-source code under the MIT License with no proprietary blobs, advertisements, or unwanted background services.
