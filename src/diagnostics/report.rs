use anyhow::{bail, Context, Result};
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::LazyLock;
use zip::write::SimpleFileOptions;

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_REPORT_BYTES: usize = 80 * 1024 * 1024;
const APP_FILES: &[&str] = &[
    "settings.json",
    "custom-mode-registry.json",
    "driver-mode-order.json",
    "monitor-disable-auto-transaction.json",
    "monitor-disable-transaction.json",
    "legacy-route-transaction.json",
    "manual-display-state.json",
    "valstretch.log",
    "valstretch.log.1",
    "valstretch.log.2",
    "valstretch.log.3",
];
static PROFILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([a-z]:[\\/]+Users[\\/]+)([^\\/\r\n\x22]+)").unwrap());
static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([\\/]+Config[\\/]+)([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?:-[a-z0-9]+)?)").unwrap()
});

/// 小写十六进制编码。sha2 0.11 的摘要输出类型不再实现 `LowerHex`，因此手动编码。
fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn token(value: &str) -> String {
    if value.starts_with("<redacted-") && value.ends_with('>') {
        return value.to_string();
    }
    format!(
        "<redacted-{}>",
        &sha256_hex(value.to_lowercase().as_bytes())[..16]
    )
}

pub(super) fn redact_text(text: &str) -> String {
    let result = PROFILE.replace_all(text, |caps: &regex::Captures<'_>| {
        format!("{}{}", &caps[1], token(&caps[2]))
    });
    ACCOUNT
        .replace_all(&result, |caps: &regex::Captures<'_>| {
            format!("{}{}", &caps[1], token(&caps[2]))
        })
        .into_owned()
}

pub(super) fn redact_value(value: &mut Value) {
    match value {
        Value::String(text) => *text = redact_text(text),
        Value::Array(values) => values.iter_mut().for_each(redact_value),
        Value::Object(values) => values.values_mut().for_each(redact_value),
        _ => {}
    }
}

pub struct ExportedReport {
    pub path: PathBuf,
    pub warnings: usize,
}

fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).with_context(|| format!("读取 {} 失败", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        bail!(
            "{} 超出单文件诊断上限 {MAX_FILE_BYTES} bytes",
            path.display()
        );
    }
    Ok(bytes)
}

fn collect_file(
    path: &Path,
    archive_name: String,
    entries: &mut Vec<(String, Vec<u8>)>,
    warnings: &mut Vec<String>,
) {
    match read_bounded(path) {
        Ok(bytes) => {
            let content = match String::from_utf8(bytes) {
                Ok(content) => content,
                Err(error) => {
                    warnings.push(format!("{archive_name}: 非 UTF-8 文本，未导出: {error}"));
                    return;
                }
            };
            // Parse JSON first so escaped Windows paths receive exactly the same redaction.
            let redacted = if path.extension().is_some_and(|ext| ext == "json") {
                match serde_json::from_str::<Value>(&content) {
                    Ok(mut value) => {
                        redact_value(&mut value);
                        serde_json::to_string_pretty(&value).expect("JSON Value serialization")
                    }
                    Err(error) => {
                        warnings.push(format!("{archive_name}: JSON 损坏，保留脱敏文本: {error}"));
                        redact_text(&content)
                    }
                }
            } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                content
                    .lines()
                    .map(|line| match serde_json::from_str::<Value>(line) {
                        Ok(mut value) => {
                            redact_value(&mut value);
                            serde_json::to_string(&value).expect("JSON Value serialization")
                        }
                        Err(_) => redact_text(line),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n"
            } else {
                redact_text(&content)
            };
            let size: usize = entries.iter().map(|(_, bytes)| bytes.len()).sum();
            if size + redacted.len() > MAX_REPORT_BYTES {
                warnings.push(format!("{archive_name}: 报告容量上限，未导出"));
            } else {
                entries.push((archive_name, redacted.into_bytes()));
            }
        }
        Err(error) => warnings.push(format!("{archive_name}: {error:#}")),
    }
}

pub fn export_report(destination: &Path) -> Result<ExportedReport> {
    if !destination
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
    {
        bail!(
            "诊断报告必须保存为 .zip 文件：{}。请选择 ZIP 文件名后重新导出",
            destination.display()
        );
    }
    let absolute = if destination.is_absolute() {
        destination.to_path_buf()
    } else {
        std::env::current_dir()?.join(destination)
    };
    export_from(&crate::app_paths::data_dir()?, &absolute).with_context(|| {
        format!(
            "导出诊断报告 {} 失败。请确认目标目录可写且磁盘空间充足，处理所列错误后重新导出",
            destination.display()
        )
    })
}

fn export_from(data_dir: &Path, destination: &Path) -> Result<ExportedReport> {
    log::logger().flush();
    let directory = data_dir.join("diagnostics");
    let mut warnings = Vec::new();
    if super::RECORDING_FAILED.load(Ordering::Relaxed) {
        warnings.push("本次运行有诊断写入失败；事件可能缺失，请结合运行日志判断".to_string());
    }
    let mut entries = Vec::new();
    let snapshot = super::environment::snapshot("report_export");
    entries.push((
        "current-environment.json".to_string(),
        serde_json::to_vec_pretty(&snapshot)?,
    ));
    if snapshot["complete"] != true {
        warnings.push("当前环境探针不完整，具体失败保留在 current-environment.json".into());
    }
    let mut events = Vec::new();
    let mut analysis = Analysis::default();
    match super::trace_files(&directory) {
        Ok(files) => {
            for path in files.into_iter().take(super::RETAINED_SEGMENTS) {
                let name = format!("history/{}", path.file_name().unwrap().to_string_lossy());
                collect_file(&path, name, &mut entries, &mut warnings);
            }
        }
        Err(error) => warnings.push(format!("诊断历史不可读: {error:#}")),
    }
    for (name, bytes) in &entries {
        if name.ends_with(".jsonl") {
            for (index, line) in String::from_utf8_lossy(bytes).lines().enumerate() {
                match serde_json::from_str::<Value>(line) {
                    Ok(value) if valid_event(&value) => {
                        analysis.observe(&value);
                        events.push(timeline_event(value));
                    }
                    Ok(_) => warnings.push(format!(
                        "{name}:{}: 事件结构不完整或 schema 不支持，未用于分析；原记录仍保留",
                        index + 1
                    )),
                    Err(error) => warnings.push(format!(
                        "{name}:{}: 不完整事件（可能在写入中或进程中断）: {error}",
                        index + 1
                    )),
                }
            }
        }
    }
    events.sort_by(|a, b| {
        a["timestamp_utc"]
            .as_str()
            .cmp(&b["timestamp_utc"].as_str())
            .then_with(|| a["session_id"].as_str().cmp(&b["session_id"].as_str()))
            .then_with(|| a["sequence"].as_u64().cmp(&b["sequence"].as_u64()))
    });
    if !events
        .iter()
        .any(|event| event["event"] == "session_started")
    {
        warnings.push("保留的历史中没有会话起始记录，无法确认较早事件对应的构建；请结合当前构建和原始运行日志排查".into());
    }
    for file in ["last-observed.json", "last-verified.json"] {
        let path = directory.join(file);
        if path.exists() {
            collect_file(&path, file.into(), &mut entries, &mut warnings);
        } else {
            warnings.push(format!("缺少 {file}；无法还原建立诊断记录之前的环境变化"));
        }
    }
    let mut comparison = Vec::new();
    if snapshot.get("state").is_some() {
        for (name, bytes) in &entries {
            if name == "last-observed.json" || name == "last-verified.json" {
                if let Ok(previous) = serde_json::from_slice::<Value>(bytes) {
                    if previous["schema_version"] == 1 && previous["state"].is_object() {
                        let mut changes = Vec::new();
                        super::diff_values(
                            "",
                            &previous["state"],
                            &snapshot["state"],
                            &mut changes,
                        );
                        comparison.push(json!({"baseline":name,"baseline_captured_at":previous["capture_started_utc"],"observed_at":snapshot["capture_started_utc"],"changes":changes}));
                    } else {
                        warnings.push(format!("{name}: 基线结构无效，未参与当前环境对比"));
                    }
                }
            }
        }
    }
    entries.push((
        "current-environment-changes.json".into(),
        serde_json::to_vec_pretty(&comparison)?,
    ));
    for file in APP_FILES {
        let path = data_dir.join(file);
        if path.exists() {
            collect_file(
                &path,
                format!("application/{file}"),
                &mut entries,
                &mut warnings,
            );
        }
    }
    let executable_sha256 = match std::env::current_exe().and_then(File::open) {
        Ok(mut file) => {
            let mut hash = Sha256::new();
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let size = file.read(&mut buffer)?;
                if size == 0 {
                    break;
                }
                hash.update(&buffer[..size]);
            }
            Some(hex_lower(&hash.finalize()))
        }
        Err(error) => {
            warnings.push(format!("无法计算当前程序 SHA-256: {error}"));
            None
        }
    };
    let timeline = timeline(&events, &warnings);
    entries.push(("报告说明与时间线.txt".into(), timeline.into_bytes()));
    entries.push((
        "findings.json".into(),
        serde_json::to_vec_pretty(&analysis.finish())?,
    ));
    let inventory = entries
        .iter()
        .map(|(name, bytes)| json!({"file":name, "bytes":bytes.len(), "sha256":sha256_hex(bytes)}))
        .collect::<Vec<_>>();
    let mut manifest = json!({
        "schema_version":1, "exported_at_utc":chrono::Utc::now().to_rfc3339(),
        "build":super::build_identity(), "executable_sha256": executable_sha256,
        "warnings":warnings, "files":inventory,
        "privacy":"User profile names and account GUID path components are redacted. Hardware identities and application paths are retained for correlation. No upload is performed.",
        "capture_semantics":"Local observations; snapshots span multiple API calls and exports may overlap active writes. A driver change is not proof of causation.",
    });
    redact_value(&mut manifest);
    entries.push((
        "manifest.json".into(),
        serde_json::to_vec_pretty(&manifest)?,
    ));
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        archive.start_file(name, options)?;
        archive.write_all(&bytes)?;
    }
    let bytes = archive.finish()?.into_inner();
    crate::atomic_file::write(destination, &bytes)?;
    Ok(ExportedReport {
        path: destination.to_path_buf(),
        warnings: warnings.len(),
    })
}

fn timeline(events: &[Value], warnings: &[String]) -> String {
    use std::fmt::Write;
    let mut text = String::from("ValStretch 诊断报告\n\n请把完整 ZIP 交给开发者，并说明发生问题的时间、操作步骤和实际画面。\n本报告不会自动上传。用户名及账户 GUID 路径已脱敏；保留显示器/显卡标识及应用路径便于关联，请在公开发布前检查内容。\n\n开发者阅读顺序：manifest.json → 本时间线 → history/*.jsonl → current-environment.json。\nAPI 返回成功仅表示该调用成功；仅带 verified 的回读事件可作为对应状态验证依据。\n同一次事务可跨主进程、看门狗和下次启动：按 transaction_id 关联，按 session_id + operation_id 配对。\n只有 operation_begin 没有结果可能是进程中断或历史过期，不能视为成功。\n快照并非原子采集；环境差异不代表已确定根因。没有旧基线时无法推断驱动更新前的状态。\n保留最近约 64 MiB 结构化事件；较早历史可能已轮转。\n\n采集限制/缺失：\n");
    for warning in warnings {
        let _ = writeln!(text, "- {}", redact_text(warning));
    }
    text.push_str("\n事件时间线（UTC；精确数据见 JSONL）：\n");
    for event in events {
        let data = &event["data"];
        let _ = writeln!(
            text,
            "{} session={} tx={} op={} {} {}",
            event["timestamp_utc"].as_str().unwrap_or("?"),
            event["session_id"].as_str().unwrap_or("?"),
            event["transaction_id"].as_str().unwrap_or("-"),
            event["operation_id"].as_str().unwrap_or("-"),
            event["event"].as_str().unwrap_or("?"),
            data.as_str().unwrap_or("")
        );
    }
    text
}

fn timeline_event(mut event: Value) -> Value {
    let data = &event["data"];
    let detail = match event["event"].as_str() {
        Some("runtime_log") => format!("{} {}", data["level"], data["message"]),
        Some("operation_result") => format!("{} {}", data["name"], data["outcome"]),
        Some("environment_changed") => format!(
            "基线 {}；观察到 {} 处变化，详见事件 changes（不等于确认根因）",
            data["baseline"],
            data["changes"].as_array().map_or(0, Vec::len)
        ),
        _ => data.to_string(),
    };
    let detail = if detail.chars().count() > 1500 {
        detail.chars().take(1500).collect::<String>() + "…（完整内容见 JSONL）"
    } else {
        detail
    };
    event["data"] = json!(detail);
    event
}

fn valid_event(event: &Value) -> bool {
    event["schema_version"] == 1
        && event["event"].is_string()
        && event["session_id"].is_string()
        && event["timestamp_utc"].is_string()
        && event["sequence"].is_u64()
        && event["data"].is_object()
}

#[derive(Default)]
struct Analysis {
    failures: Vec<Value>,
    environment_changes: Vec<Value>,
    incomplete_snapshots: Vec<Value>,
    active_display_changes: Vec<Value>,
    begins: std::collections::BTreeMap<(String, String), Value>,
    results: std::collections::BTreeSet<(String, String)>,
}

impl Analysis {
    fn observe(&mut self, event: &Value) {
        let data = &event["data"];
        let location = json!({"session_id":event["session_id"],"transaction_id":event["transaction_id"],"operation_id":event["operation_id"],"sequence":event["sequence"],"timestamp_utc":event["timestamp_utc"]});
        let key = (
            event["session_id"].as_str().unwrap_or("").to_string(),
            event["operation_id"].as_str().unwrap_or("").to_string(),
        );
        match event["event"].as_str() {
            Some("operation_begin") => { self.begins.insert(key, json!({"location":location,"name":data["name"]})); }
            Some("operation_result") => {
                self.results.insert(key);
                if data["outcome"]["status"] == "error" {
                    self.failures.push(json!({"location":location,"name":data["name"],"error_chain":data["outcome"]["error_chain"]}));
                }
            }
            Some("environment_changed") => self.environment_changes.push(json!({"location":location,"baseline":data["baseline"],"baseline_captured_at":data["baseline_captured_at"],"changed_fields":data["changes"].as_array().map(|changes|changes.iter().map(|change|change["path"].clone()).collect::<Vec<_>>())})),
            Some("environment_snapshot") if data["complete"] != true => self.incomplete_snapshots.push(json!({"location":location,"stage":data["stage"]})),
            Some("auto_active_observation") if data["changed"] == true => self.active_display_changes.push(json!({"location":location,"matches_target":data["matches_target"],"target":data["target"],"sample":data["sample"]})),
            _ => {}
        }
    }

    fn finish(self) -> Value {
        let unresolved = self
            .begins
            .into_iter()
            .filter(|(key, _)| !self.results.contains(key))
            .map(|(_, value)| value)
            .collect::<Vec<_>>();
        json!({"schema_version":1,"operation_failures":self.failures,"environment_changes":self.environment_changes,"active_display_changes":self.active_display_changes,"incomplete_snapshots":self.incomplete_snapshots,"operations_without_result":unresolved,"interpretation":"Observed evidence only. Missing results can mean work in progress, interruption or expired history; environment and active display changes are not proven causes."})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn redaction_preserves_hardware_identity_and_correlates_paths() {
        let mut value = json!({"path":r"C:\Users\Alice\AppData\Local\VALORANT\Saved\Config\01234567-89ab-cdef-0123-456789abcdef-ap\WindowsClient", "monitor":r"\\?\DISPLAY#ABC#123", "error":r"Access denied C:\Users\Alice\file"});
        redact_value(&mut value);
        assert!(!value.to_string().contains("Alice"));
        assert!(!value.to_string().contains("01234567-89ab-cdef"));
        assert_eq!(value["monitor"], r"\\?\DISPLAY#ABC#123");
        assert!(value["path"].as_str().unwrap().contains(&token("Alice")));
        assert!(value["error"].as_str().unwrap().contains(&token("Alice")));
        let once = value.clone();
        redact_value(&mut value);
        assert_eq!(once, value);
    }

    #[test]
    fn broken_history_is_reported_and_recovery_file_is_never_changed() {
        let root =
            std::env::temp_dir().join(format!("vs-report-{}", crate::recovery::transaction_id()));
        fs::create_dir_all(root.join("diagnostics")).unwrap();
        fs::write(
            root.join("diagnostics/trace-test.jsonl"),
            "{broken\n[]\nnull\n42\n",
        )
        .unwrap();
        let journal = root.join("monitor-disable-auto-transaction.json");
        fs::write(
            &journal,
            r#"{"transaction_id":"old","path":"C:\\Users\\Alice\\a"}"#,
        )
        .unwrap();
        let original = fs::read(&journal).unwrap();
        let output = root.join("report.zip");
        let report = export_from(&root, &output).unwrap();
        assert!(report.warnings > 0);
        let mut zip = zip::ZipArchive::new(File::open(&output).unwrap()).unwrap();
        let mut manifest = String::new();
        zip.by_name("manifest.json")
            .unwrap()
            .read_to_string(&mut manifest)
            .unwrap();
        assert!(manifest.contains("不完整事件"));
        assert!(manifest.contains("事件结构不完整"));
        let mut journal_export = String::new();
        zip.by_name("application/monitor-disable-auto-transaction.json")
            .unwrap()
            .read_to_string(&mut journal_export)
            .unwrap();
        assert!(!journal_export.contains("Alice"));
        assert_eq!(fs::read(journal).unwrap(), original);
        drop(zip);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn findings_keep_apply_and_restore_errors_and_do_not_call_pending_work_successful() {
        let mut analysis = Analysis::default();
        for (session, operation, name, status) in [
            ("main", "1", "apply", "error"),
            ("watchdog", "1", "restore", "error"),
            ("main", "2", "still_running", ""),
        ] {
            analysis.observe(&json!({"session_id":session,"operation_id":operation,"transaction_id":"tx-1","event":"operation_begin","data":{"name":name}}));
            if !status.is_empty() {
                analysis.observe(&json!({"session_id":session,"operation_id":operation,"transaction_id":"tx-1","event":"operation_result","data":{"name":name,"outcome":{"status":status,"error_chain":name}}}));
            }
        }
        let findings = analysis.finish();
        assert_eq!(findings["operation_failures"].as_array().unwrap().len(), 2);
        assert_eq!(
            findings["operations_without_result"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            findings["operations_without_result"][0]["name"],
            "still_running"
        );
    }

    #[test]
    fn redaction_handles_escaped_windows_paths_in_log_messages() {
        let original =
            r#"path=\"C:\\Users\\Alice\\Config\\01234567-89ab-cdef-0123-456789abcdef-ap\\x\""#;
        let redacted = redact_text(original);
        assert!(!redacted.contains("Alice"));
        assert!(!redacted.contains("01234567-89ab-cdef"));
        assert_eq!(redact_text(&redacted), redacted);
    }

    #[test]
    fn active_display_changes_include_focus_and_recovery_without_claiming_cause() {
        let mut analysis = Analysis::default();
        for (changed, matches_target) in [(true, false), (false, false), (true, true)] {
            analysis.observe(&json!({"event":"auto_active_observation","transaction_id":"tx-1",
                "data":{"changed":changed,"matches_target":matches_target,"sample":{"foreground_pid":42},"target":{"mode_id":"target"}}}));
        }
        let findings = analysis.finish();
        let changes = findings["active_display_changes"].as_array().unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0]["matches_target"], false);
        assert_eq!(changes[1]["matches_target"], true);
        assert_eq!(changes[0]["sample"]["foreground_pid"], 42);
        assert!(findings["operation_failures"]
            .as_array()
            .unwrap()
            .is_empty());
    }
}
