use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use toml::Value;

const TRANSLATION_RESOURCES: &[(&str, &str)] = &[
    ("ZH_CN", "assets/i18n/zh-CN.toml"),
    ("EN", "assets/i18n/en.toml"),
    ("ZH_TW", "assets/i18n/zh-TW.toml"),
    ("ZH_HK", "assets/i18n/zh-HK.toml"),
    ("JA", "assets/i18n/ja.toml"),
    ("KO", "assets/i18n/ko.toml"),
    ("RU", "assets/i18n/ru.toml"),
];

fn main() {
    build_identity();
    let translations = verify_translations();
    generate_translation_tables(&translations);
    // 固定 Slint 语言 edition，升级 Slint 时显式评估并迁移语言行为变化。
    let slint_config = slint_build::CompilerConfiguration::new().with_edition((1, 19));
    slint_build::compile_with_config("ui/app-window.slint", slint_config)
        .expect("Slint 界面编译失败");

    // 把 assets/logo/valorant.ico 作为应用图标（资源 ID 1）嵌入 exe：资源管理器 /
    // 任务栏进程图标用它，运行期 set_window_icon() 也以资源 ID 1 经 WM_SETICON 应用到窗口。
    // 仅 MSVC 目标编译资源（gnu 目标无 rc.exe，且 README 的交叉 check 走 gnu，跳过以免破坏 check）。
    if cfg!(target_os = "windows") && cfg!(target_env = "msvc") {
        // 图标属于正式产物的一部分：资源编译器缺失或编译失败都必须让构建失败。
        embed_resource::compile("icon.rc", embed_resource::NONE)
            .manifest_required()
            .unwrap_or_else(|error| {
                panic!(
                    "嵌入 icon.rc 失败：{error}；请确认已安装 Windows SDK（提供 rc.exe）后重新构建"
                )
            });
    }
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=assets/logo/valorant.ico");
    for (_, path) in TRANSLATION_RESOURCES {
        println!("cargo:rerun-if-changed={path}");
    }
}

fn build_identity() {
    fn git(args: &[&str]) -> Option<String> {
        let output = std::process::Command::new("git").args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    }
    // Source archives may have no Git metadata; report that explicitly in diagnostics.
    let commit = git(&["rev-parse", "HEAD"]);
    let dirty = git(&["status", "--porcelain", "--untracked-files=normal"])
        .map(|status| (!status.is_empty()).to_string());
    println!(
        "cargo:rustc-env=VALSTRETCH_GIT_COMMIT={}",
        commit.as_deref().unwrap_or("unavailable")
    );
    println!(
        "cargo:rustc-env=VALSTRETCH_BUILD_DIRTY={}",
        dirty.as_deref().unwrap_or("unavailable")
    );
    println!(
        "cargo:rustc-env=VALSTRETCH_BUILD_TARGET={}",
        std::env::var("TARGET").expect("Cargo TARGET")
    );
    for path in [
        "src",
        "ui",
        "assets",
        "Cargo.toml",
        "Cargo.lock",
        "build.rs",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    for name in ["HEAD", "index", "packed-refs"] {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"]) {
        if let Some(path) = git(&["rev-parse", "--git-path", &reference]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}

fn verify_translations() -> Vec<(&'static str, BTreeMap<String, String>)> {
    let translations = TRANSLATION_RESOURCES
        .iter()
        .map(|&(name, path)| (name, read_translation(path)))
        .collect::<Vec<_>>();
    let base_path = TRANSLATION_RESOURCES[0].1;
    let base_keys = translations[0]
        .1
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();

    for ((_, path), (_, entries)) in TRANSLATION_RESOURCES[1..].iter().zip(&translations[1..]) {
        let keys = entries.keys().map(String::as_str).collect::<BTreeSet<_>>();
        let missing = base_keys.difference(&keys).copied().collect::<Vec<_>>();
        let extra = keys.difference(&base_keys).copied().collect::<Vec<_>>();

        if !missing.is_empty() || !extra.is_empty() {
            panic!(
                "i18n key mismatch in {path} against {base_path}: missing: {:?}; extra: {:?}",
                missing, extra
            );
        }
    }

    translations
}

fn read_translation(path: &str) -> BTreeMap<String, String> {
    let content =
        fs::read_to_string(path).unwrap_or_else(|e| panic!("读取语言文件失败 {path}: {e}"));
    let value = toml::from_str::<Value>(&content)
        .unwrap_or_else(|e| panic!("解析语言文件失败 {path}: {e}"));
    let mut entries = BTreeMap::new();
    flatten_translation("", &value, &mut entries);
    entries
}

fn flatten_translation(prefix: &str, value: &Value, entries: &mut BTreeMap<String, String>) {
    match value {
        Value::Table(table) => {
            for (key, value) in table {
                let next = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_translation(&next, value, entries);
            }
        }
        Value::String(value) => {
            entries.insert(prefix.to_string(), value.clone());
        }
        _ => panic!("语言文件仅允许字符串值: {prefix}"),
    }
}

fn generate_translation_tables(translations: &[(&str, BTreeMap<String, String>)]) {
    let mut generated =
        String::from("// @generated by build.rs from assets/i18n/*.toml. Do not edit.\n\n");
    for (name, entries) in translations {
        writeln!(generated, "static {name}: &[(&str, &str)] = &[").expect("写入内存字符串不应失败");
        for (key, value) in entries {
            writeln!(generated, "    ({key:?}, {value:?}),").expect("写入内存字符串不应失败");
        }
        generated.push_str("];\n\n");
    }

    let output_path = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo 未提供 OUT_DIR"))
        .join("i18n_generated.rs");
    fs::write(&output_path, generated)
        .unwrap_or_else(|e| panic!("写入生成翻译表失败 {}: {e}", output_path.display()));
}
