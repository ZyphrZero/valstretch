//! Mouse sensitivity conversions used by the advanced-settings calculator.

// Equal-DPI game conversions preserve cm/360 by taking the source/target yaw ratio.
// CS2 exposes `m_yaw = 0.022`; VALORANT's established measured yaw is `0.07`.
const CS2_YAW: f64 = 0.022;
const VALORANT_YAW: f64 = 0.07;

// 16:9 → 4:3 aspect ratio conversion preserves screen-distance-to-angle mapping.
// Given VALORANT's horizontal FOV of 103° at 16:9 and Hor+ scaling (vertical FOV constant),
// the 4:3 horizontal FOV becomes ~86.63°. To keep the same physical mouse movement for the
// same angular rotation: new_sens = old_sens × tan(new_fov/2) / tan(old_fov/2) ≈ 0.75.
const ASPECT_RATIO_FACTOR: f64 = 0.75;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitivityConversion {
    AspectRatio16By9To4By3,
    Cs2ToValorant,
    ValorantToCs2,
}

impl SensitivityConversion {
    pub fn from_index(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::AspectRatio16By9To4By3),
            1 => Some(Self::Cs2ToValorant),
            2 => Some(Self::ValorantToCs2),
            _ => None,
        }
    }
}

pub fn convert(value: f64, conversion: SensitivityConversion) -> f64 {
    match conversion {
        SensitivityConversion::AspectRatio16By9To4By3 => value * ASPECT_RATIO_FACTOR,
        SensitivityConversion::Cs2ToValorant => value * CS2_YAW / VALORANT_YAW,
        SensitivityConversion::ValorantToCs2 => value * VALORANT_YAW / CS2_YAW,
    }
}

pub fn sanitize_input(text: &str) -> String {
    let mut sanitized = String::with_capacity(text.len());
    let mut has_decimal = false;

    for ch in text.chars() {
        if ch.is_ascii_digit() {
            sanitized.push(ch);
        } else if ch == '.' && !has_decimal {
            sanitized.push(ch);
            has_decimal = true;
        }
    }

    sanitized
}

/// Keep enough precision for a useful round trip without filling the compact UI.
pub fn format_result(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }

    let formatted = format!("{value:.6}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    Some(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-12);
    }

    #[test]
    fn converts_cs2_to_valorant_using_yaw_coefficients() {
        let converted = convert(1.0, SensitivityConversion::Cs2ToValorant);
        assert_close(converted, 0.314_285_714_285_714_3);
    }

    #[test]
    fn converts_valorant_to_cs2_using_the_inverse_ratio() {
        let converted = convert(0.35, SensitivityConversion::ValorantToCs2);
        assert_close(converted, 1.113_636_363_636_363_5);
    }

    #[test]
    fn game_conversion_round_trip_preserves_the_input() {
        let valorant = convert(1.7, SensitivityConversion::Cs2ToValorant);
        let cs2 = convert(valorant, SensitivityConversion::ValorantToCs2);
        assert_close(cs2, 1.7);
    }

    #[test]
    fn keeps_the_existing_aspect_ratio_conversion() {
        let converted = convert(0.4, SensitivityConversion::AspectRatio16By9To4By3);
        assert_close(converted, 0.3);
    }

    #[test]
    fn sanitizes_decimal_input_for_all_conversion_modes() {
        assert_eq!(sanitize_input(" 1a.2.3 "), "1.23");
        assert_eq!(sanitize_input(".35"), ".35");
    }

    #[test]
    fn formats_up_to_six_decimal_places_without_trailing_zeroes() {
        assert_eq!(format_result(0.314_285_714), Some("0.314286".to_string()));
        assert_eq!(format_result(1.25), Some("1.25".to_string()));
        assert_eq!(format_result(0.0), Some("0".to_string()));
        assert_eq!(format_result(f64::INFINITY), None);
    }
}
