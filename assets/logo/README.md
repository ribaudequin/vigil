# Vigil — logo proposals

Six mark proposals in two families: three **8-bit pixel** marks and three **smooth vector** counterparts. All adapt the current eye-in-diamond mark and use Vigil's dark/cyan palette.

- `proposals.png` — side-by-side preview of the pixel family (A/B/C, lockup, sizes, light tiles).
- `proposals-smooth.png` — side-by-side preview of the smooth vector family (A/B/C, lockup, sizes, light tiles).

The pixel family follows the stepped pixel language of the EPUBShelf icon (`build/icon.svg` and `build/icon-micro.svg`). The smooth family keeps the same ideas — window, diamond eye, reticle — with clean curves and rounded corners instead of a pixel grid.

## Selected versions (2026-12-28)

- **App icon:** B smooth — canonical source `b-diamond-smooth/`; exports in `chosen/app-b-smooth/`.
- **Bandua Studio ensemble:** B pixel (8-bit) — canonical source `b-pixel-diamond/`; exports in `chosen/bandua-b-pixel/`.

Each export folder contains transparent RGBA PNGs from 16 to 1024 px and a multi-size `icon.ico` (16, 24, 32, 48, 64, 128, 256). The 16 and 24 px PNGs use the micro variant; 32 px and above use the master.

Tray and monochrome variants for the B smooth app icon are in `chosen/app-b-smooth/`:

- `tray/color/icon-{16,18,20,22,24,32,36,48}.png` — compact dark rounded field, thicker ring, cyan pupil; no glint at 24 px and below; transparent outside the field. Sources: `b-diamond-smooth/tray.svg` and `tray-micro.svg`.
- `mono/black/icon-{16,18,20,22,24,32,36,48,64,128,256,512,1024}.png` — single black ink on transparent background; glint cut out as a hole at 32 px and above; for light backgrounds and as a macOS template base.
- `mono/white/icon-{same sizes}.png` — the same glyph in white for dark backgrounds. Sources: `b-diamond-smooth/mono.svg` and `mono-micro.svg` (recolour `#000000` to `#FFFFFF`; the white PNGs are generated this way).
- `variants-preview.png` — preview sheet with real-size strips on dark and light backgrounds.

Final app/installer wiring is still pending (Phase 4/8).

## Proposals

| | Pixel folder | Smooth folder | Idea | Character |
|---|---|---|---|---|
| A | `a-pixel-window/` | `a-window-smooth/` | Pale window holding a dark eye with a cyan iris | Closest to the EPUBShelf Pixel Arc composition |
| B | `b-pixel-diamond/` | `b-diamond-smooth/` | Pale diamond ring with dark interior, cyan pupil and pale glint | Closest to the current Vigil mark; **recommended** — clearest at 16 px |
| C | `c-pixel-reticle/` | `c-reticle-smooth/` | Four pale focus corners framing a cyan diamond eye | Most technical / "watch" / reticle reading |

All proposals keep the wordmark out of the icon treatment: `VIGIL` stays in IBM Plex Sans (14% letter-spacing) and `MARKET WATCH` in IBM Plex Mono, as in the dashboard mockups.

## Files per proposal

- `icon.svg` — master mark, 1024×1024, `viewBox="0 0 800 800"`. Use from 32 px up.
- `icon-micro.svg` — small-size variant for 16–24 px. Drops the glint (and, for A pixel, the eye cutout; for A smooth, the eye cutout), keeping the silhouette and iris/pupil readable.
- `preview.png` — 512×512 RGBA raster of the master, rendered with headless Chrome.

## Design spec

Shared:

- **Field:** `#0E151E` (Vigil surface), `rect x=40 y=40 width=720 height=720 rx=170`.
- **Ink:** `#F2F7FB` for the window, diamond ring, brackets, glint.
- **Accent:** `#5FD4E8` for the iris, pupil and eye diamond.
- **Limits:** three colours, flat fills, no gradients, no shadows.
- **Light backgrounds:** the dark rounded field carries the mark, so the same file works on light surfaces; test tiles for 24/48 px on `#F2F7FB` are shown in both preview sheets.
- **Small sizes:** master at 32 px and above, `icon-micro.svg` at 16–24 px.

Pixel family:

- **Grid:** 40-unit square grid inside an 800×800 viewBox (20×20 cells); all edges, steps and corners sit on multiples of 40. The only curve is the outer field radius (`rx=170`), matching EPUBShelf. No strokes on the pixel shapes.

Smooth vector family:

- Continuous curves, rounded joins and circular pupils on the same 800×800 frame. A uses a rounded window (`rx=164`) and a cubic almond eye; B uses a rounded diamond ring; C uses 72-unit round-capped brackets and a 45°-rotated rounded square for the cyan eye.

## Rendering

Previews were rasterised with headless Chrome. Transparent RGBA PNG example for a 512 px master:

```sh
printf '<html><body style="margin:0;background:transparent"><img src="file://%s" width="%s" height="%s" style="display:block"></body></html>' \
  "$PWD/icon.svg" 512 512 > /tmp/vigil-render.html
google-chrome --headless --disable-gpu --no-sandbox --hide-scrollbars \
  --default-background-color=00000000 --force-device-scale-factor=1 \
  --screenshot="$PWD/preview.png" --window-size=512,512 file:///tmp/vigil-render.html
```

Wordmark text in the preview sheets uses a system fallback because IBM Plex is not installed locally; production UI keeps IBM Plex Sans/Mono.

The selected `.ico` and PNG sets are in `chosen/`; tray, mono and final app/installer packaging (Phase 4/8) are still pending.
