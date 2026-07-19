use std::collections::HashSet;
use std::fs;
use toml::Value;

const TRANSLATION_PATHS: &[&str] = &[
    "assets/i18n/zh-CN.toml",
    "assets/i18n/en.toml",
    "assets/i18n/zh-TW.toml",
    "assets/i18n/zh-HK.toml",
    "assets/i18n/ja.toml",
    "assets/i18n/ko.toml",
    "assets/i18n/ru.toml",
];

fn main() {
    verify_translations();
    slint_build::compile("ui/app-window.slint").expect("Slint 界面编译失败");

    // 把 assets/logo/valorant.ico 作为应用图标（资源 ID 1）嵌入 exe：资源管理器 /
    // 任务栏进程图标用它，运行期 set_window_icon() 也以资源 ID 1 经 WM_SETICON 应用到窗口。
    // 仅 MSVC 目标编译资源（gnu 目标无 rc.exe，且 README 的交叉 check 走 gnu，跳过以免破坏 check）。
    if cfg!(target_os = "windows") && cfg!(target_env = "msvc") {
        embed_resource::compile("icon.rc", embed_resource::NONE);
    }
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=assets/logo/valorant.ico");
    for path in TRANSLATION_PATHS {
        println!("cargo:rerun-if-changed={path}");
    }
}

fn verify_translations() {
    let base_path = TRANSLATION_PATHS[0];
    let base = read_translation_keys(base_path);

    for path in &TRANSLATION_PATHS[1..] {
        let keys = read_translation_keys(path);
        let mut missing: Vec<_> = base.difference(&keys).cloned().collect();
        let mut extra: Vec<_> = keys.difference(&base).cloned().collect();
        missing.sort();
        extra.sort();

        if !missing.is_empty() || !extra.is_empty() {
            panic!(
                "i18n key mismatch in {path} against {base_path}: missing: {:?}; extra: {:?}",
                missing, extra
            );
        }
    }
}

fn read_translation_keys(path: &str) -> HashSet<String> {
    let content =
        fs::read_to_string(path).unwrap_or_else(|e| panic!("读取语言文件失败 {path}: {e}"));
    let value = toml::from_str::<Value>(&content)
        .unwrap_or_else(|e| panic!("解析语言文件失败 {path}: {e}"));
    let mut keys = HashSet::new();
    flatten_translation_keys("", &value, &mut keys);
    keys
}

fn flatten_translation_keys(prefix: &str, value: &Value, keys: &mut HashSet<String>) {
    match value {
        Value::Table(table) => {
            for (key, value) in table {
                let next = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_translation_keys(&next, value, keys);
            }
        }
        Value::String(_) => {
            keys.insert(prefix.to_string());
        }
        _ => panic!("语言文件仅允许字符串值: {prefix}"),
    }
}
