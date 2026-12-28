# Vigil v1 — Mockup Notes (Phase 3)

Source: OpenPencil document `tab-7b3984-5`, page `1447402550:56`; saved as `/home/marcelo/vigil-v1.fig`.
PNG exports: 1440×900, 1× scale, dark theme, PT-PT copy. English strings must fit the same layouts.

## Tokens

| Token | Value | Use |
|---|---|---|
| `bg` | `#080C11` | App background |
| `sidebar` | `#0A0F15` | Sidebar |
| `surface` | `#0E151E` | Cards and controls |
| `inner` | `#0B1119` / `#0A1017` | Inner panels, path fields, key caps |
| `border` | `#1B2836` | Card and control borders |
| `border-soft` | `#151F2B` | Row dividers |
| `text` | `#F2F7FB` / `#EAF1F8` | Primary text |
| `text-2` | `#8B9AAC` / `#93A3B5` | Secondary text |
| `text-3` | `#5F7083` | Muted labels |
| `accent` | `#5FD4E8` | Active nav, links, focus, primary actions |
| `mint` | `#55DBA6` / `#6FE3B3` | Positive values, fresh/OK states |
| `coral` | `#FF7A7A` / `#FF9A8E` | Negative values, warnings |
| `amber` | `#F2BC62` | Price alerts, badges |
| `sand` | `#D9BB92` | Crypto labels |

## Typography and spacing

- UI: IBM Plex Sans (400/500/600); data, labels, paths and keys: IBM Plex Mono (400/500/600).
- Page title 28/600; card title 14/600; body 10–12.5; labels 8.5–10; mono data 9–11.5.
- Shell: sidebar 216 px; content 1152 px (x 252–1404); header controls 36 px high; footer rule at y 848.
- Cards: radius 14; inner controls radius 6–10; border 1 px; padding 20–24.
- Dashboard grid: 4 columns × 276 px, gap 16; card height 112; row pitch 124.
- Status is never shown by colour alone: pair dots with text labels and +/− signs.

## Screen notes and required states

### Global
- Data states: `Atualizado` (fresh), `Em cache`, `Desatualizado` (stale), `Offline`. The dashboard header shows the legend; detail shows `FRESCO`; Settings shows `Atualizado · 19/19` and `Último erro`.
- Notifications are off by default (`notifications = false`). Alerts and Settings show the disabled state; `Testar notificação` exists in both.
- No unread badge is defined in v1; bell and sidebar show no numeric badge.
- Author shown as `Marcelo Salvador · Bandua Studio`.

### Dashboard
- Default watchlist: 4 crypto, 10 US stocks, 5 PSI-20 stocks (19 assets); logos come from `resources/CRYPTO`, `resources/US_EQ`, `resources/PT_EQ` in Phase 4.
- Loading: cached quotes immediately, placeholders for missing values. Empty/invalid watchlist: config validation error with file path; last valid model stays active.
- Offline/stale: keep last values, show state label and last update time; delayed `.LS` quotes show `atraso de 15 min`.
- Table layout (`C`) uses the same data and status labels; no filter or sort in v1.

### Asset detail
- Active example: BTC, 7 d at 1 h (168 completed bars). Periods 60 d / 120 d / 240 d use the 1 d interval; the chart header states the active interval and period.
- Backfill: `Obter histórico (1 ano)` is explicit and per asset. States: idle, running, success, empty, rate-limited, error; never automatic.
- Chart: crosshair and keyboard cursor/focus ring; no zoom/pan. Accessible summary: period, interval, latest value, period low/high, bar count.
- Missing data shows an em dash. ATR without OHLC is labelled `ATR% (proxy)`. Forming bar is excluded.
- MACD histogram is shown as % of latest close. Signal shows factor contributions, agreement count and the next score that changes the label.

### Alerts
- Four kinds only: price above/below (per asset), 24 h change (absolute), RSI high, RSI low. Profiles: Crypto 120 min / 10% / RSI 80-20; Stocks + PSI-20 30 min / 5% / RSI 70-30.
- History: newest first, up to 50 rows shown, 30 days kept. Empty state: `Sem alertas nos últimos 30 dias`.
- System notifications off by default: delivery is `App + toast`; when enabled, one summary per cycle (up to 5 lines) plus toast. Failed system notifications are logged and retried once; history and toast always work. Notification availability text must be platform-neutral (no hardcoded D-Bus).
- Baseline on first cycle or when the last snapshot is older than 24 h; cooldown per asset and kind; cached/stale/offline data never changes state.

### Settings
- One `config.toml` holds preferences, watchlist and alert rules; no separate watchlist/alerts files and no visual editor.
- Refresh interval: 60–600 s (default 60 s); presets 60/300/600 s.
- Paths: config, data and logs with copy buttons; logs path comes from `craft-platform`. With `--isolated` or empty overrides, show in-memory/no-file state.
- Config validation: valid badge or error text with file path; invalid edits are never overwritten. DB failure shows a persistent notice and keeps the app usable.
- Shortcuts follow PLAN §3.8: Enter, Esc, C, R/F5, H, T/I/P, F, Ctrl+1/2, Ctrl+,; single-key shortcuts are ignored while typing.

### About & credits
- Version from `CARGO_PKG_VERSION`; author Marcelo Salvador · Bandua Studio; MIT license.
- Support: Ko-fi, Patreon, GitHub; ETH and SOL with copy button and explorer link (Etherscan / Solscan); ETH valid on any EVM chain.
- Data attribution: CoinGecko and Yahoo Finance links; note that returns exclude dividends.
- Update check only on demand: states idle, checking, up to date, new version (release link), error; no startup check, download or install.
