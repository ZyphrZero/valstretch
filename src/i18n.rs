//! TOML-backed localization.
//!
//! Language resources live in `assets/i18n/*.toml`. Build-time checks ensure the
//! supported language files expose the same key set.

use std::collections::HashMap;
use std::sync::LazyLock;

use toml::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    ZhCn,
    En,
    ZhTw,
    ZhHk,
    Ja,
    Ko,
    Ru,
}

impl Language {
    pub const ALL: [Self; 7] = [
        Self::ZhCn,
        Self::En,
        Self::ZhTw,
        Self::ZhHk,
        Self::Ja,
        Self::Ko,
        Self::Ru,
    ];

    pub fn from_index(value: i32) -> Self {
        match value {
            0 => Self::ZhCn,
            1 => Self::En,
            2 => Self::ZhTw,
            3 => Self::ZhHk,
            4 => Self::Ja,
            5 => Self::Ko,
            6 => Self::Ru,
            _ => panic!("invalid language index: {value}"),
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::En => "en",
            Self::ZhTw => "zh-TW",
            Self::ZhHk => "zh-HK",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::Ru => "ru",
        }
    }
}

static ZH_CN: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("zh-CN", include_str!("../assets/i18n/zh-CN.toml")));
static EN: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("en", include_str!("../assets/i18n/en.toml")));
static ZH_TW: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("zh-TW", include_str!("../assets/i18n/zh-TW.toml")));
static ZH_HK: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("zh-HK", include_str!("../assets/i18n/zh-HK.toml")));
static JA: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("ja", include_str!("../assets/i18n/ja.toml")));
static KO: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("ko", include_str!("../assets/i18n/ko.toml")));
static RU: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("ru", include_str!("../assets/i18n/ru.toml")));

pub fn t(language: Language, key: &str) -> String {
    resource(language)
        .get(key)
        .unwrap_or_else(|| panic!("missing i18n key `{key}` in {}", language.code()))
        .clone()
}

pub fn tr(language: Language, key: &str, args: &[String]) -> String {
    let mut text = t(language, key);
    for (i, arg) in args.iter().enumerate() {
        text = text.replace(&format!("{{{i}}}"), arg);
    }
    text
}

pub fn option_list(language: Language, keys: &[&str]) -> Vec<String> {
    keys.iter().map(|key| t(language, key)).collect()
}

fn resource(language: Language) -> &'static HashMap<String, String> {
    match language {
        Language::ZhCn => &ZH_CN,
        Language::En => &EN,
        Language::ZhTw => &ZH_TW,
        Language::ZhHk => &ZH_HK,
        Language::Ja => &JA,
        Language::Ko => &KO,
        Language::Ru => &RU,
    }
}

fn parse_resource(language: &str, content: &str) -> HashMap<String, String> {
    let value = toml::from_str::<Value>(content)
        .unwrap_or_else(|e| panic!("failed to parse {language} i18n resource: {e}"));
    let mut map = HashMap::new();
    flatten("", &value, &mut map);
    map
}

fn flatten(prefix: &str, value: &Value, map: &mut HashMap<String, String>) {
    match value {
        Value::Table(table) => {
            for (key, value) in table {
                let next = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(&next, value, map);
            }
        }
        Value::String(value) => {
            map.insert(prefix.to_string(), value.clone());
        }
        _ => panic!("i18n resource values must be strings: {prefix}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_language_resources_have_matching_keys() {
        let base_keys: std::collections::HashSet<_> = ZH_CN.keys().map(String::as_str).collect();

        for language in Language::ALL {
            let keys: std::collections::HashSet<_> =
                resource(language).keys().map(String::as_str).collect();
            assert_eq!(base_keys, keys, "{} key mismatch", language.code());
        }
    }

    #[test]
    fn supported_language_resources_preserve_placeholders() {
        for language in Language::ALL {
            for (key, base_value) in ZH_CN.iter() {
                let translated = &resource(language)[key];
                assert_eq!(
                    placeholders(base_value),
                    placeholders(translated),
                    "{} placeholder mismatch in {key}",
                    language.code()
                );
            }
        }
    }

    #[test]
    fn interpolation_replaces_numbered_arguments() {
        assert_eq!(
            tr(
                Language::En,
                "runtime.resolution_switched",
                &["1440".to_string(), "1080".to_string()]
            ),
            "Desktop resolution switched to 1440x1080."
        );
    }

    #[test]
    fn language_indices_and_codes_are_stable() {
        let expected = ["zh-CN", "en", "zh-TW", "zh-HK", "ja", "ko", "ru"];

        for (index, code) in expected.into_iter().enumerate() {
            assert_eq!(Language::from_index(index as i32).code(), code);
        }
    }

    fn placeholders(text: &str) -> Vec<String> {
        let bytes = text.as_bytes();
        let mut values = Vec::new();
        let mut start = 0;

        while start < bytes.len() {
            if bytes[start] != b'{' {
                start += 1;
                continue;
            }
            let mut end = start + 1;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end > start + 1 && end < bytes.len() && bytes[end] == b'}' {
                values.push(text[start..=end].to_string());
                start = end + 1;
            } else {
                start += 1;
            }
        }

        values.sort();
        values
    }
}
