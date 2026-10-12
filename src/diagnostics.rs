//! Local diagnostic evidence, independent of the recovery journals.
//! Recording failures are surfaced but must never stop device restoration.

mod environment;
mod report;

pub use report::{export_report, ExportedReport};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const SEGMENT_BYTES: u64 = 2 * 1024 * 1024;
const RETAINED_SEGMENTS: usize = 32;
static RECORDER: OnceLock<Mutex<Recorder>> = OnceLock::new();
static RECORDING_FAILED: AtomicBool = AtomicBool::new(false);
static OPERATION_COUNTER: AtomicU64 = AtomicU64::new(0);
static SNAPSHOT_LOCK: Mutex<()> = Mutex::new(());
thread_local! { static TRANSACTION: RefCell<Option<String>> = const { RefCell::new(None) }; }

struct Recorder {
    directory: PathBuf,
    session_id: String,
    started: Instant,
    sequence: u64,
    segment: u64,
    segment_bytes: u64,
}

impl Recorder {
    fn new(directory: PathBuf) -> Result<Self> {
        fs::create_dir_all(&directory)
            .with_context(|| format!("创建诊断目录 {} 失败", directory.display()))?;
        Ok(Self {
            directory,
            session_id: crate::recovery::transaction_id(),
            started: Instant::now(),
            sequence: 0,
            segment: 0,
            segment_bytes: 0,
        })
    }

    fn write(&mut self, mut event: Value, limit: u64) -> Result<()> {
        self.sequence += 1;
        event["schema_version"] = json!(1);
        event["session_id"] = json!(self.session_id);
        event["pid"] = json!(std::process::id());
        event["sequence"] = json!(self.sequence);
        event["timestamp_utc"] =
            json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        event["elapsed_ms"] = json!(self.started.elapsed().as_millis());
        report::redact_value(&mut event);
        let mut bytes = serde_json::to_vec(&event)?;
        bytes.push(b'\n');
        if bytes.len() as u64 > limit {
            anyhow::bail!(
                "单条诊断事件过大（{} bytes，最大 {limit}），事件 {} 未写入",
                bytes.len(),
                event["event"]
            );
        }
        if self.segment_bytes > 0 && self.segment_bytes + bytes.len() as u64 > limit {
            self.segment += 1;
            self.segment_bytes = 0;
        }
        let path = self.directory.join(format!(
            "trace-{}-{:06}.jsonl",
            self.session_id, self.segment
        ));
        // Each process owns its segments; watchdogs never append to the parent's file.
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        file.write_all(&bytes)
            .with_context(|| format!("写入 {} 失败", path.display()))?;
        file.flush()?;
        if event["event"] != "runtime_log" {
            file.sync_data()?;
        }
        self.segment_bytes += bytes.len() as u64;
        if self.segment_bytes == bytes.len() as u64 {
            prune_segments(&self.directory, RETAINED_SEGMENTS, &path)?;
        }
        Ok(())
    }
}

fn trace_files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("trace-") && name.ends_with(".jsonl") && entry.file_type()?.is_file() {
            files.push((entry.metadata()?.modified()?, entry.path()));
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

fn prune_segments(directory: &Path, keep: usize, current: &Path) -> Result<()> {
    for path in trace_files(directory)?.into_iter().skip(keep) {
        if path != current {
            fs::remove_file(&path)
                .with_context(|| format!("清理旧诊断分段 {} 失败", path.display()))?;
        }
    }
    Ok(())
}

pub fn directory() -> Result<PathBuf> {
    Ok(crate::app_paths::data_dir()?.join("diagnostics"))
}

pub fn init(role: &str) -> Result<()> {
    if RECORDER.get().is_some() {
        return Ok(());
    }
    let recorder = Recorder::new(directory()?)?;
    let _ = RECORDER.set(Mutex::new(recorder));
    record(
        "session_started",
        json!({"role": role, "build": build_identity()}),
    );
    Ok(())
}

fn build_identity() -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "git_commit": env!("VALSTRETCH_GIT_COMMIT"),
        "dirty": env!("VALSTRETCH_BUILD_DIRTY"),
        "target": env!("VALSTRETCH_BUILD_TARGET"),
        "debug_assertions": cfg!(debug_assertions),
    })
}

pub fn enabled() -> bool {
    RECORDER.get().is_some()
}

/// Lightweight evidence after a phase: no driver loading or catalog enumeration while
/// monitors are disabled. Errors remain observations, never transaction failures.
pub fn display_checkpoint(stage: &str, gdi_device_name: &str) {
    if !enabled() {
        return;
    }
    let started = Instant::now();
    let monitors = crate::monitor_device::enumerate_present_monitors();
    let desktop = crate::display::get_display_mode(gdi_device_name);
    record(
        "display_checkpoint",
        json!({
            "stage":stage, "gdi_device_name":gdi_device_name,
            "duration_ms":started.elapsed().as_millis(), "atomic":false,
            "monitors": environment::probe(monitors), "desktop":environment::probe(desktop),
        }),
    );
}

pub fn record(event: &str, data: Value) {
    let transaction = TRANSACTION.with(|id| id.borrow().clone());
    record_for(event, transaction.as_deref(), None, data);
}

fn record_for(event: &str, transaction: Option<&str>, operation: Option<&str>, data: Value) {
    let Some(recorder) = RECORDER.get() else {
        return;
    };
    let result = recorder
        .lock()
        .map_err(|_| anyhow::anyhow!("诊断记录锁损坏"))
        .and_then(|mut recorder| {
            recorder.write(json!({
            "event": event, "transaction_id": transaction, "operation_id": operation, "data": data,
        }), SEGMENT_BYTES)
        });
    if let Err(error) = result {
        recording_error(&error);
    }
}

fn recording_error(error: &anyhow::Error) {
    if !RECORDING_FAILED.swap(true, Ordering::Relaxed) {
        log::error!(target: "vs::diagnostics", "自动诊断记录不完整: {error:#}。请检查 ValStretch 数据目录的可写权限和剩余空间，处理后重启应用再重试；仍可导出已保留的报告，恢复操作会继续执行");
    }
}

pub struct TransactionScope {
    previous: Option<String>,
    _thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}

pub fn transaction(id: &str) -> TransactionScope {
    TransactionScope {
        previous: TRANSACTION.with(|current| current.replace(Some(id.to_owned()))),
        _thread_bound: std::marker::PhantomData,
    }
}

impl Drop for TransactionScope {
    fn drop(&mut self) {
        TRANSACTION.with(|current| {
            current.replace(self.previous.take());
        });
    }
}

/// Records requests before execution and returned values/full error chains afterwards.
/// A begin without a result is evidence of interruption, never evidence of success.
pub fn observe<T: Serialize>(
    name: &str,
    request: Value,
    execute: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let operation = Operation::begin(name, request);
    let result = execute();
    operation.finish(&result);
    result
}

pub struct Operation {
    id: String,
    transaction: Option<String>,
    name: String,
    started: Instant,
}

impl Operation {
    pub fn begin(name: &str, request: Value) -> Self {
        let operation = Self {
            id: format!(
                "{}-{}",
                std::process::id(),
                OPERATION_COUNTER.fetch_add(1, Ordering::Relaxed)
            ),
            transaction: TRANSACTION.with(|id| id.borrow().clone()),
            name: name.to_string(),
            started: Instant::now(),
        };
        record_for(
            "operation_begin",
            operation.transaction.as_deref(),
            Some(&operation.id),
            json!({"name": name, "request": request}),
        );
        operation
    }

    pub fn finish<T: Serialize>(self, result: &Result<T>) {
        let outcome = match result {
            Ok(value) => json!({"status": "ok", "returned": value}),
            Err(error) => json!({"status": "error", "error_chain": format!("{error:#}")}),
        };
        record_for(
            "operation_result",
            self.transaction.as_deref(),
            Some(&self.id),
            json!({"name": self.name, "duration_ms": self.started.elapsed().as_millis(), "outcome": outcome}),
        );
    }
}

pub fn runtime_log(level: log::Level, target: &str, message: String) {
    if target != "vs::diagnostics" && (target.starts_with("vs") || target.starts_with("valstretch"))
    {
        record(
            "runtime_log",
            json!({"level": level.as_str(), "target": target, "message": message}),
        );
    }
}

#[cfg(windows)]
pub(crate) fn driver_component_loaded(capability: &str, path: &Path) {
    if !enabled() {
        return;
    }
    record(
        "driver_component_loaded",
        json!({
            "capability":capability,"path":path,
            "file_version":environment::probe(environment::file_version(path)),
        }),
    );
}

/// Read-only capture. It is called on workers at boundaries, never in a polling loop.
pub fn checkpoint(stage: &str, verified_restoration: bool) {
    if !enabled() {
        return;
    }
    let result = (|| -> Result<()> {
        let _guard = SNAPSHOT_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("诊断快照锁损坏"))?;
        let snapshot = environment::snapshot(stage);
        let directory = directory()?;
        record("environment_snapshot", snapshot.clone());
        if snapshot.get("state").is_none() {
            return Ok(());
        }
        compare_baseline(&directory, "last-observed.json", &snapshot)?;
        compare_baseline(&directory, "last-verified.json", &snapshot)?;
        // Do not replace a good baseline with an incomplete probe or an active stretched desktop.
        save_baselines(&directory, &snapshot, stage, verified_restoration)?;
        Ok(())
    })();
    if let Err(error) = result {
        recording_error(&error);
    }
}

fn save_baselines(
    directory: &Path,
    snapshot: &Value,
    stage: &str,
    verified_restoration: bool,
) -> Result<()> {
    if snapshot["complete"] == true && (stage == "startup" || verified_restoration) {
        crate::atomic_file::write_json(&directory.join("last-observed.json"), snapshot)?;
        if verified_restoration {
            crate::atomic_file::write_json(&directory.join("last-verified.json"), snapshot)?;
        }
    }
    Ok(())
}

fn compare_baseline(directory: &Path, file: &str, snapshot: &Value) -> Result<()> {
    let path = directory.join(file);
    let previous = match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) if value["schema_version"] == 1 && value["state"].is_object() => value,
            Ok(_) => anyhow::bail!("诊断基线 {file} 结构无效或 schema 不支持，已保留原文件；请导出报告交给开发者分析后再处理该基线"),
            Err(error) => {
                record(
                    "baseline_unreadable",
                    json!({"file": file, "error": error.to_string()}),
                );
                anyhow::bail!("诊断基线 {file} 损坏，已保留原文件: {error}");
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            record("baseline_missing", json!({"file": file}));
            return Ok(());
        }
        Err(error) => return Err(error).context("读取诊断基线失败"),
    };
    let mut changes = Vec::new();
    diff_values("", &previous["state"], &snapshot["state"], &mut changes);
    if !changes.is_empty() {
        record(
            "environment_changed",
            json!({
                "baseline": file, "baseline_captured_at": previous["capture_started_utc"],
                "observed_at": snapshot["capture_started_utc"], "changes": changes,
                "meaning": "observed_difference_not_proven_cause",
            }),
        );
    }
    Ok(())
}

fn diff_values(path: &str, before: &Value, after: &Value, changes: &mut Vec<Value>) {
    if before == after {
        return;
    }
    match (before, after) {
        (Value::Object(a), Value::Object(b)) => {
            let keys = a
                .keys()
                .chain(b.keys())
                .collect::<std::collections::BTreeSet<_>>();
            for key in keys {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                diff_values(
                    &format!("{path}/{escaped}"),
                    &before[key],
                    &after[key],
                    changes,
                );
            }
        }
        _ => changes.push(json!({"path": path, "before": before, "after": after})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_complete_records_and_monotonic_sequence() {
        let dir = std::env::temp_dir().join(format!(
            "vs-diagnostics-{}",
            crate::recovery::transaction_id()
        ));
        let mut recorder = Recorder::new(dir.clone()).unwrap();
        for index in 0..12 {
            recorder
                .write(json!({"event": "test", "index": index}), 500)
                .unwrap();
        }
        let files = trace_files(&dir).unwrap();
        assert!(files.len() > 1);
        let mut sequences = Vec::new();
        for path in &files {
            assert!(fs::metadata(path).unwrap().len() <= 500);
            for line in fs::read_to_string(path).unwrap().lines() {
                let value: Value = serde_json::from_str(line).unwrap();
                sequences.push(value["sequence"].as_u64().unwrap());
            }
        }
        sequences.sort();
        assert_eq!(sequences, (1..=12).collect::<Vec<_>>());
        prune_segments(&dir, 2, &files[0]).unwrap();
        assert_eq!(trace_files(&dir).unwrap().len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn driver_and_identity_changes_are_explicit_and_baseline_is_immutable() {
        let before =
            json!({"driver": {"version":"1"}, "monitors": {"physical-A": {"gdi":"DISPLAY29"}}});
        let after =
            json!({"driver": {"version":"2"}, "monitors": {"physical-A": {"gdi":"DISPLAY1"}}});
        let mut changes = Vec::new();
        diff_values("", &before, &after, &mut changes);
        assert_eq!(changes.len(), 2);
        assert_eq!(
            changes[0],
            json!({"path":"/driver/version", "before":"1", "after":"2"})
        );
        assert_eq!(before["driver"]["version"], "1");
    }

    #[test]
    fn nested_transaction_context_is_restored() {
        let outer = transaction("outer");
        {
            let _inner = transaction("inner");
            assert_eq!(
                TRANSACTION.with(|id| id.borrow().clone()).as_deref(),
                Some("inner")
            );
        }
        assert_eq!(
            TRANSACTION.with(|id| id.borrow().clone()).as_deref(),
            Some("outer")
        );
        drop(outer);
        assert!(TRANSACTION.with(|id| id.borrow().is_none()));
    }

    #[test]
    fn failure_and_partial_probes_cannot_replace_verified_baseline() {
        let dir =
            std::env::temp_dir().join(format!("vs-baseline-{}", crate::recovery::transaction_id()));
        let original = json!({"complete":true,"state":{"driver":"1","mode":"original"}});
        save_baselines(&dir, &original, "after_auto_restore", true).unwrap();
        let path = dir.join("last-verified.json");
        let bytes = fs::read(&path).unwrap();
        save_baselines(
            &dir,
            &json!({"complete":false,"state":{"driver":"2"}}),
            "after_auto_restore",
            true,
        )
        .unwrap();
        save_baselines(
            &dir,
            &json!({"complete":true,"state":{"mode":"stretched"}}),
            "after_auto_restore",
            false,
        )
        .unwrap();
        save_baselines(
            &dir,
            &json!({"complete":true,"state":{"driver":"2"}}),
            "startup",
            false,
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(fs::read_to_string(dir.join("last-observed.json"))
            .unwrap()
            .contains('2'));
        fs::remove_dir_all(dir).unwrap();
    }
}
