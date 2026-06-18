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
}

impl Language {
    pub fn from_index(value: i32) -> Self {
        match value {
            0 => Self::ZhCn,
            1 => Self::En,
            _ => panic!("invalid language index: {value}"),
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::En => "en",
        }
    }
}

static ZH_CN: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("zh-CN", include_str!("../assets/i18n/zh-CN.toml")));
static EN: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse_resource("en", include_str!("../assets/i18n/en.toml")));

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
        let zh_keys: std::collections::HashSet<_> = ZH_CN.keys().collect();
        let en_keys: std::collections::HashSet<_> = EN.keys().collect();

        assert_eq!(zh_keys, en_keys);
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
}
