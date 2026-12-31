# Vigil

**A native desktop market dashboard for a configurable watchlist of cryptocurrencies, US stocks and PSI-20 stocks.**

<p><sub>A <b>Bandua Studio</b> project · by Marcelo Salvador</sub></p>

Vigil is written in pure Rust with egui through `craft-ui` and `craft-theme`: a native window, with no Electron and no webview.

> **Status:** v0.2.0, the first tagged release. The Linux x86_64 AppImage and `.deb` are published; Windows and macOS packages are planned for a later release.

## Features

- Configurable TOML watchlist with built-in defaults for crypto, US stocks and PSI-20.
- CoinGecko and Yahoo Finance quotes, refreshed about every 60 seconds with jitter.
- SQLite quote cache at startup, plus US and Euronext Lisbon market sessions, holidays and early closes.
- Table and card layouts, sparklines, and an asset detail view with RSI, EMA, MACD, Bollinger bands, ATR and a composite signal.
- Alerts with cooldown, history and system notifications.
- Offline backtest of the signals, file logging and a dark theme.
- Interface in European Portuguese (PT-PT) and English, following the system language or a saved choice.
- About & credits screen with version, author, license, repository link, support options and an update check that runs only when the user asks.

## Platforms

| Platform | Architecture | Artifacts |
|---|---|---|
| Linux | x86_64 | AppImage, `.deb` |
| Windows | x86_64 | Installer, portable `.zip` (planned) |
| macOS | arm64 | Native app build (planned) |

Release `v0.2.0` includes the Linux x86_64 AppImage and `.deb`, with a `SHA256SUMS` file. Each tagged release includes build artifacts and `SHA256SUMS` for every platform it ships.

## Building from source

Vigil needs Rust 1.95 or later.

```bash
git clone https://github.com/ribaudequin/vigil.git
cd vigil
cargo build --workspace
cargo run -p vigil
```

Run the checks locally:

```bash
cargo xtask ci
cargo run -p vigil -- --isolated --smoke-test
```

Optional startup switches: `--config-dir DIR`, `--data-dir DIR`, `--log-dir DIR` (empty disables that layer), `--isolated`, or the `VIGIL_CONFIG_DIR`, `VIGIL_DATA_DIR`, `VIGIL_LOG_DIR` and `VIGIL_ISOLATED=1` environment variables. Set `COINGECKO_API_KEY` to use a CoinGecko Demo key; the keyless lane works without it.

Package spikes (unsigned, local or CI):

```bash
bash packaging/linux/package.sh
pwsh packaging/windows/package.ps1
bash packaging/macos/package.sh   # macOS only
```

The selected B smooth app icon, `icon.ico`, tray colour PNGs and monochrome black/white PNGs live in `assets/logo/chosen/app-b-smooth/` and are embedded in the window, Windows executables and each package's icon folders.

## Unsigned Builds — Not Unsafe

**Vigil is not code-signed with a paid certificate.** This is a **deliberate choice**, not a security issue. The project is open source and unfunded, so we do not buy Microsoft or Apple code-signing certificates and we do not notarize macOS builds. The binaries are built transparently on GitHub Actions and you can verify them yourself.

| Platform | What you'll see | How to run it |
|---|---|---|
| **Windows** | SmartScreen: *"Windows protected your PC — unknown publisher"* | Click **More info** → **Run anyway** |
| **macOS** | Gatekeeper: *"cannot be opened because the developer cannot be verified"* | Right-click the app → **Open**, or run `xattr -d com.apple.quarantine /Applications/Vigil.app` |
| **Linux** | No warning (unsigned `.deb`/`.AppImage` work normally) | Install `.deb` or run `.AppImage` directly |

> **This does NOT mean Vigil is unsafe.** It means we don't pay for a code-signing certificate. The source is open, the build runs on GitHub Actions, and every release publishes SHA-256 checksums. See [SECURITY.md](SECURITY.md) for details.

## Support

Vigil is free and open source. If it's useful to you, you can support the work:

<p>
  <a href="https://ko-fi.com/A0383T5"><img src="https://img.shields.io/badge/Ko--fi-Buy%20me%20a%20coffee-ff5f5f?style=flat&logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://patreon.com/banduastudio"><img src="https://img.shields.io/badge/Patreon-Support-f96854?style=flat&logo=patreon&logoColor=white" alt="Patreon"></a>
</p>

**Cryptocurrency** — the ETH address accepts any EVM-compatible chain:

| Coin | Address | Explorer |
|---|---|---|
| ETH | `0x466f0c3ee495a3dc851fafa5c4720ab2fdcd4af4` | [Etherscan](https://etherscan.io/address/0x466f0c3ee495a3dc851fafa5c4720ab2fdcd4af4) |
| SOL | `Hnw5z47sk1hS6FsnCLfgX8pZhDryQVnZpzWJjSSRV5Nf` | [Solscan](https://solscan.io/account/Hnw5z47sk1hS6FsnCLfgX8pZhDryQVnZpzWJjSSRV5Nf) |

The app's **About & credits** screen is planned to show the same support options.

## License

[MIT](./LICENSE) — see the [LICENSE](LICENSE) file for details.

## Fonts and credits

The interface uses **IBM Plex Sans** and **IBM Plex Mono** (© IBM Corp.), licensed under the [SIL Open Font License 1.1](https://openfontlicense.org/). The fonts are embedded in the application. The license text is in [`assets/fonts/OFL.txt`](assets/fonts/OFL.txt) and ships with each package: `usr/share/doc/vigil/licenses/IBM-Plex-OFL.txt` on Linux, `licenses\IBM-Plex-OFL.txt` in the Windows portable folder and `Vigil.app/Contents/Resources/licenses/IBM-Plex-OFL.txt` on macOS.

Asset logos in [`assets/logos/`](assets/logos/) are embedded too and are not covered by the MIT license. Their owners and usage terms are described in [`assets/logos/NOTICE`](assets/logos/NOTICE), which ships beside the font license as `asset-logos-NOTICE.txt`.
