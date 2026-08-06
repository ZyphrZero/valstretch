//! Build-time generated localization tables.
//!
//! Language resources live in `assets/i18n/*.toml`. Build-time checks ensure the
//! supported language files expose the same key set, then emit sorted static
//! tables so runtime lookup needs no parsing, allocation, or initialization.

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

include!(concat!(env!("OUT_DIR"), "/i18n_generated.rs"));

pub fn t(language: Language, key: &str) -> String {
    lookup(language, key).to_owned()
}

pub fn tr<T: AsRef<str>>(language: Language, key: &str, args: &[T]) -> String {
    let template = lookup(language, key);
    if args.is_empty() {
        return template.to_owned();
    }

    interpolate(template, args)
}

pub fn option_list(language: Language, keys: &[&str]) -> Vec<String> {
    keys.iter().map(|key| t(language, key)).collect()
}

fn resource(language: Language) -> &'static [(&'static str, &'static str)] {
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

fn lookup(language: Language, key: &str) -> &'static str {
    let entries = resource(language);
    let index = entries
        .binary_search_by(|(candidate, _)| candidate.cmp(&key))
        .unwrap_or_else(|_| panic!("missing i18n key `{key}` in {}", language.code()));
    entries[index].1
}

fn interpolate<T: AsRef<str>>(template: &str, args: &[T]) -> String {
    let bytes = template.as_bytes();
    let mut output = String::with_capacity(template.len());
    let mut cursor = 0;

    while let Some(relative_start) = template[cursor..].find('{') {
        let start = cursor + relative_start;
        output.push_str(&template[cursor..start]);

        let mut end = start + 1;
        let mut index = 0usize;
        let mut valid = false;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            valid = true;
            index = match index
                .checked_mul(10)
                .and_then(|value| value.checked_add(usize::from(bytes[end] - b'0')))
            {
                Some(value) => value,
                None => {
                    valid = false;
                    break;
                }
            };
            end += 1;
        }

        let has_canonical_index = valid
            && end < bytes.len()
            && bytes[end] == b'}'
            && (end == start + 2 || bytes[start + 1] != b'0');
        if has_canonical_index {
            if let Some(arg) = args.get(index) {
                output.push_str(arg.as_ref());
                cursor = end + 1;
                continue;
            }
        }

        output.push('{');
        cursor = start + 1;
    }

    output.push_str(&template[cursor..]);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_language_resources_have_matching_keys() {
        let base_keys: std::collections::HashSet<_> = ZH_CN.iter().map(|(key, _)| *key).collect();

        for language in Language::ALL {
            let keys: std::collections::HashSet<_> =
                resource(language).iter().map(|(key, _)| *key).collect();
            assert_eq!(base_keys, keys, "{} key mismatch", language.code());
        }
    }

    #[test]
    fn supported_language_resources_preserve_placeholders() {
        for language in Language::ALL {
            for &(key, base_value) in ZH_CN {
                let translated = lookup(language, key);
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
    fn interpolation_replaces_each_argument_in_one_pass() {
        assert_eq!(
            interpolate("{1}/{0}/{1}", &["first", "second"]),
            "second/first/second"
        );
        assert_eq!(
            interpolate("keep {2} and {00}", &["zero"]),
            "keep {2} and {00}"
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
