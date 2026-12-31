# Security Policy — Vigil

## Supported versions

Security fixes target the `main` branch and the latest tagged release (currently `v0.2.0`). Older commits and pre-release builds are supported on a best-effort basis only.

## Reporting a vulnerability

**Do not open a public issue for security vulnerabilities.** Use GitHub's private reporting channel instead:

- **Report privately:** [Report a vulnerability](https://github.com/ribaudequin/vigil/security/advisories/new)
- **Repository:** https://github.com/ribaudequin/vigil

Please include the version, platform, steps to reproduce, and the impact you observed.

## Unsigned Builds — Not Unsafe

**Vigil builds are not code-signed.** The project is open source and has no funding for paid certificates. We do not buy Microsoft or Apple code-signing certificates, and macOS builds are not notarized. This is a deliberate choice, not a defect or a security incident.

| Platform | What you'll see | How to run it |
|---|---|---|
| **Windows** | SmartScreen: *"Windows protected your PC — unknown publisher"* | Click **More info** → **Run anyway** |
| **macOS** | Gatekeeper: *"cannot be opened because the developer cannot be verified"* | Right-click the app → **Open**, or run `xattr -d com.apple.quarantine /Applications/Vigil.app` |
| **Linux** | No warning (unsigned `.deb`/`.AppImage` work normally) | Install `.deb` or run `.AppImage` directly |

Every tagged release publishes `SHA256SUMS`. Verify a downloaded file before running it:

```bash
sha256sum -c SHA256SUMS
```

On macOS use `shasum -a 256 -c SHA256SUMS`.

## Security model

When implemented, Vigil will:

- Keep settings, watchlist, history, alerts and cache on the local machine (TOML configuration and SQLite data).
- Use no account and no telemetry.
- Read quotes from CoinGecko and Yahoo Finance, and check for updates on GitHub only when the user asks.
- Keep the CoinGecko demo API key, if one is set, in the `COINGECKO_API_KEY` environment variable and out of the repository.

Do not include API keys, local databases or personal configuration in bug reports.

## Scope

Reports about the release artifacts, update check, local data handling, network requests or configuration parsing are in scope. The lack of code signing is a documented project decision and is not treated as a vulnerability.
