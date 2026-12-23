use crate::warnings::SilkprintWarning;

/// Calculate the WCAG 2.1 relative luminance of an sRGB color.
///
/// Input: hex color string (e.g., "#1a1a2e").
/// Output: luminance value between 0.0 (black) and 1.0 (white).
pub fn relative_luminance(hex: &str) -> Option<f64> {
    let [r, g, b] = channels(hex)?;

    let to_linear = |c: u8| -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };

    let r_lin = to_linear(r);
    let g_lin = to_linear(g);
    let b_lin = to_linear(b);

    Some(0.2126 * r_lin + 0.7152 * g_lin + 0.0722 * b_lin)
}

/// Calculate the WCAG 2.1 contrast ratio between two colors.
///
/// Returns a ratio >= 1.0 (e.g., 4.5 for AA compliance).
pub fn contrast_ratio(fg_hex: &str, bg_hex: &str) -> Option<f64> {
    let l1 = relative_luminance(fg_hex)?;
    let l2 = relative_luminance(bg_hex)?;

    let (lighter, darker) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    Some((lighter + 0.05) / (darker + 0.05))
}

fn channels(hex: &str) -> Option<[u8; 3]> {
    let hex = hex.trim_start_matches('#');
    if !hex.is_ascii() {
        return None;
    }
    let digit = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok();
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    match hex.len() {
        3 => Some([digit(0)? * 17, digit(1)? * 17, digit(2)? * 17]),
        6 => Some([byte(0)?, byte(2)?, byte(4)?]),
        _ => None,
    }
}

/// Whether this is a color such as `#7fd1c7` or `#7dc`.
pub fn is_hex(color: &str) -> bool {
    color.strip_prefix('#').is_some_and(|digits| {
        matches!(digits.len(), 3 | 6) && digits.bytes().all(|digit| digit.is_ascii_hexdigit())
    })
}

/// `from` with `amount` (0 to 1) of `to` stirred in. Returns `from` unchanged
/// if either isn't a hex color.
pub fn mix(from: &str, to: &str, amount: f64) -> String {
    let (Some(a), Some(b)) = (channels(from), channels(to)) else {
        return from.to_string();
    };
    // A weighted average of two bytes is a byte.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::as_conversions
    )]
    let blend = |i: usize| {
        let (a, b) = (f64::from(a[i]), f64::from(b[i]));
        (b - a).mul_add(amount.clamp(0.0, 1.0), a).round() as u8
    };
    format!("#{:02x}{:02x}{:02x}", blend(0), blend(1), blend(2))
}

/// `color`, moved toward `text` as far as it takes to read small print in it.
pub fn readable(color: &str, on: &str, text: &str) -> String {
    (0..10)
        .map(|step| mix(color, text, f64::from(step) / 10.0))
        .find(|color| contrast_ratio(color, on).is_none_or(|ratio| ratio >= 4.5))
        .unwrap_or_else(|| text.to_string())
}

/// Whether two colors read as different at a glance.
pub fn distinct(a: &str, b: &str) -> bool {
    let (Some(a), Some(b)) = (channels(a), channels(b)) else {
        return a != b;
    };
    let apart = a.iter().zip(b).map(|(a, b)| u32::from(a.abs_diff(b)));
    apart.sum::<u32>() > 60
}

/// Check a foreground/background pair and emit a warning if contrast is insufficient.
pub fn check_contrast(
    element: &str,
    fg_hex: &str,
    bg_hex: &str,
    minimum: f64,
) -> Option<SilkprintWarning> {
    let ratio = contrast_ratio(fg_hex, bg_hex)?;
    if ratio < minimum {
        Some(SilkprintWarning::ContrastRatio {
            element: element.to_string(),
            ratio,
            minimum,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_hex_colors_mean_the_same_as_long_ones() {
        assert_eq!(channels("#f80"), channels("#ff8800"));
        assert_eq!(mix("#fff", "#000", 0.5), mix("#ffffff", "#000000", 0.5));
        for bad in ["#ff", "#gggggg", "#\u{e9}\u{e9}\u{e9}", ""] {
            assert_eq!(channels(bad), None, "{bad}");
        }
    }
}
