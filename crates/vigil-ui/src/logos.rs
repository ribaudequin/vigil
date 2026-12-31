//! Asset logos embedded from `assets/logos/` and loaded as egui textures.
//!
//! Logos are decorative: callers fall back to a letter badge when an asset has
//! no embedded file. See `assets/logos/NOTICE` for ownership and usage notes.

use craft::egui::{self, ColorImage, Context, TextureHandle, TextureId, TextureOptions};

/// Embedded logos, keyed by the base ticker in uppercase (no exchange suffix).
const LOGOS: &[(&str, &[u8])] = &[
    (
        "BTC",
        include_bytes!("../../../assets/logos/CRYPTO/BTC.png"),
    ),
    (
        "ETH",
        include_bytes!("../../../assets/logos/CRYPTO/ETH.png"),
    ),
    (
        "SOL",
        include_bytes!("../../../assets/logos/CRYPTO/SOL.png"),
    ),
    (
        "ZEC",
        include_bytes!("../../../assets/logos/CRYPTO/ZEC.png"),
    ),
    (
        "AAPL",
        include_bytes!("../../../assets/logos/US_EQ/AAPL.png"),
    ),
    ("AMD", include_bytes!("../../../assets/logos/US_EQ/AMD.png")),
    ("ANT", include_bytes!("../../../assets/logos/US_EQ/ANT.png")),
    (
        "AVGO",
        include_bytes!("../../../assets/logos/US_EQ/AVGO.png"),
    ),
    (
        "GOOGL",
        include_bytes!("../../../assets/logos/US_EQ/GOOGL.png"),
    ),
    ("IBM", include_bytes!("../../../assets/logos/US_EQ/IBM.png")),
    (
        "META",
        include_bytes!("../../../assets/logos/US_EQ/META.png"),
    ),
    (
        "NVDA",
        include_bytes!("../../../assets/logos/US_EQ/NVDA.png"),
    ),
    (
        "SNDK",
        include_bytes!("../../../assets/logos/US_EQ/SNDK.png"),
    ),
    (
        "SPCX",
        include_bytes!("../../../assets/logos/US_EQ/SPCX.png"),
    ),
    (
        "TSLA",
        include_bytes!("../../../assets/logos/US_EQ/TSLA.png"),
    ),
    ("CTT", include_bytes!("../../../assets/logos/PT_EQ/CTT.png")),
    ("EDP", include_bytes!("../../../assets/logos/PT_EQ/EDP.png")),
    (
        "GALP",
        include_bytes!("../../../assets/logos/PT_EQ/GALP.png"),
    ),
    ("PHR", include_bytes!("../../../assets/logos/PT_EQ/PHR.png")),
    (
        "RENE",
        include_bytes!("../../../assets/logos/PT_EQ/RENE.png"),
    ),
];

/// Base ticker used for the lookup: text before the first `.`, uppercase.
fn base_symbol(symbol: &str) -> String {
    symbol
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase()
}

/// Embedded PNG bytes for an asset symbol (`BTC`, `AAPL`, `CTT.LS`, ...).
fn bytes(symbol: &str) -> Option<&'static [u8]> {
    let base = base_symbol(symbol);
    LOGOS
        .iter()
        .find(|(name, _)| *name == base)
        .map(|(_, bytes)| *bytes)
}

fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buffer).ok()?;
    if frame.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let size = [frame.width as usize, frame.height as usize];
    let pixels = &buffer[..frame.buffer_size()];
    match frame.color_type {
        png::ColorType::Rgba => Some(ColorImage::from_rgba_unmultiplied(size, pixels)),
        png::ColorType::Rgb => {
            let mut rgba = Vec::with_capacity(size[0] * size[1] * 4);
            for pixel in pixels.chunks(3) {
                rgba.extend_from_slice(pixel);
                rgba.push(255);
            }
            Some(ColorImage::from_rgba_unmultiplied(size, &rgba))
        }
        _ => None,
    }
}

/// Texture for an asset logo, decoded and cached on first use for this context.
///
/// Returns `None` when the asset has no embedded logo; callers draw a fallback.
#[allow(deprecated)] // craft's egui deprecates `Id::new`; this key must stay stable across frames.
pub fn texture(ctx: &Context, symbol: &str) -> Option<TextureId> {
    let base = base_symbol(symbol);
    let id = egui::Id::new(("vigil-logo", &base));
    if let Some(handle) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
        return Some(handle.id());
    }
    let image = decode(bytes(&base)?)?;
    let handle = ctx.load_texture(format!("vigil-logo-{base}"), image, TextureOptions::LINEAR);
    let texture = handle.id();
    ctx.data_mut(|data| data.insert_temp(id, handle));
    Some(texture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_logo_decodes_to_240_rgba() {
        assert_eq!(LOGOS.len(), 20);
        for (name, bytes) in LOGOS {
            let image = decode(bytes).unwrap_or_else(|| panic!("{name} must decode"));
            assert_eq!(image.size, [240, 240], "{name}");
        }
    }

    #[test]
    fn every_default_watchlist_asset_has_a_logo() {
        for asset in vigil_core::Config::default().watchlist() {
            assert!(
                bytes(&asset.symbol).is_some(),
                "missing logo for {} ({})",
                asset.symbol,
                asset.key
            );
        }
    }

    #[test]
    fn lookup_uses_the_base_ticker() {
        assert!(bytes("BTC").is_some());
        assert!(bytes("btc").is_some());
        assert!(bytes("CTT.LS").is_some());
        assert!(bytes("aapl").is_some());
        assert!(bytes("NOPE").is_none());
        assert!(bytes("").is_none());
    }

    #[test]
    fn texture_is_cached_per_context() {
        let ctx = Context::default();
        let first = texture(&ctx, "BTC").expect("BTC logo");
        let second = texture(&ctx, "btc").expect("cached BTC logo");
        assert_eq!(first, second);
        assert!(texture(&ctx, "NOPE").is_none());
    }
}
