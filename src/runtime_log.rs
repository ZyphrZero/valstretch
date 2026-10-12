//! 终端、持久化文件与应用内运行日志的统一分发。

use crate::app_paths;
use anyhow::{Context, Result};
use log::{Log, Metadata, Record};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// `push_log` 已直接写入 UI；使用独立 target 镜像到终端，避免再次进入 UI 队列。
pub const UI_MIRROR_TARGET: &str = "valstretch::ui_log";
pub const LOG_FILE_NAME: &str = "valstretch.log";

const MAX_LOG_FILE_BYTES: u64 = 8 * 1024 * 1024;
const LOG_BACKUP_COUNT: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeLogEntry {
    pub timestamp: String,
    pub level: log::Level,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeLogBuffer {
    entries: Arc<Mutex<VecDeque<RuntimeLogEntry>>>,
}

impl RuntimeLogBuffer {
    fn push(&self, entry: RuntimeLogEntry) {
        self.entries
            .lock()
            .expect("运行日志缓冲区互斥锁损坏（持锁线程 panic）")
            .push_back(entry);
    }

    pub fn drain(&self) -> Vec<RuntimeLogEntry> {
        self.entries
            .lock()
            .expect("运行日志缓冲区互斥锁损坏（持锁线程 panic）")
            .drain(..)
            .collect()
    }
}

struct RuntimeLogger {
    terminal: Box<dyn Log + Send + Sync>,
    buffer: RuntimeLogBuffer,
    file: Mutex<PersistentLogFile>,
    file_error_reported: AtomicBool,
}

impl Log for RuntimeLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.terminal.enabled(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }

        self.terminal.log(record);
        crate::diagnostics::runtime_log(record.level(), record.target(), record.args().to_string());
        if let Err(error) = self
            .file
            .lock()
            .map_err(|_| anyhow::anyhow!("持久化日志文件互斥锁损坏（持锁线程 panic）"))
            .and_then(|mut file| file.write_record(record))
        {
            self.report_file_error(error);
        }
        if is_application_target(record.target()) {
            self.buffer.push(RuntimeLogEntry {
                timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
                level: record.level(),
                message: record.args().to_string(),
            });
        }
    }

    fn flush(&self) {
        self.terminal.flush();
        if let Err(error) = self
            .file
            .lock()
            .map_err(|_| anyhow::anyhow!("持久化日志文件互斥锁损坏（持锁线程 panic）"))
            .and_then(|mut file| file.flush())
        {
            self.report_file_error(error);
        }
    }
}

impl RuntimeLogger {
    fn report_file_error(&self, error: anyhow::Error) {
        if self.file_error_reported.swap(true, Ordering::AcqRel) {
            return;
        }
        self.buffer.push(RuntimeLogEntry {
            timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
            level: log::Level::Error,
            message: format!(
                "持久化日志文件失败: {error:#}。请检查日志文件所在目录的权限或安全软件拦截，然后重启 ValStretch 重试"
            ),
        });
    }
}

/// 安装日志分发器，并返回供 UI 定期排空的接收缓冲区。
pub fn init(default_filter: &'static str) -> Result<RuntimeLogBuffer> {
    let terminal =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter))
            .build();
    let max_level = terminal.filter();
    let buffer = RuntimeLogBuffer::default();
    let file = PersistentLogFile::open_default()?;
    let logger = RuntimeLogger {
        terminal: Box::new(terminal),
        buffer: buffer.clone(),
        file: Mutex::new(file),
        file_error_reported: AtomicBool::new(false),
    };

    log::set_boxed_logger(Box::new(logger)).context("安装 ValStretch 日志分发器失败")?;
    log::set_max_level(max_level);
    Ok(buffer)
}

/// 当前运行日志路径，固定与其他应用数据位于同一目录。
pub fn log_path() -> Result<PathBuf> {
    app_paths::file(LOG_FILE_NAME)
}

struct PersistentLogFile {
    path: PathBuf,
    writer: BufWriter<File>,
}

impl PersistentLogFile {
    fn open_default() -> Result<Self> {
        let path = log_path()?;
        Self::open(&path)
    }

    fn open(path: &Path) -> Result<Self> {
        let parent = path
            .parent()
            .with_context(|| format!("日志文件路径没有父目录: {}", path.display()))?;
        fs::create_dir_all(parent)
            .with_context(|| format!("创建日志目录失败: {}", parent.display()))?;
        rotate_log_if_needed(path, MAX_LOG_FILE_BYTES)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| {
                format!(
                    "打开持久化日志文件失败: {}。请检查目录权限或安全软件拦截",
                    path.display()
                )
            })?;
        Ok(Self {
            path: path.to_path_buf(),
            writer: BufWriter::new(file),
        })
    }

    fn write_record(&mut self, record: &Record<'_>) -> Result<()> {
        let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        writeln!(
            self.writer,
            "[{timestamp}] [{}] [{}] {}",
            record.level(),
            record.target(),
            record.args()
        )
        .with_context(|| format!("写入持久化日志失败: {}", self.path.display()))?;
        self.writer
            .flush()
            .with_context(|| format!("刷新持久化日志失败: {}", self.path.display()))
    }

    fn flush(&mut self) -> Result<()> {
        self.writer
            .flush()
            .with_context(|| format!("刷新持久化日志失败: {}", self.path.display()))
    }
}

fn rotate_log_if_needed(path: &Path, max_bytes: u64) -> Result<()> {
    let size = match fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("读取日志文件大小失败: {}", path.display()))
        }
    };
    if size < max_bytes {
        return Ok(());
    }

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("日志文件名不是有效 UTF-8: {}", path.display()))?;
    for index in (1..=LOG_BACKUP_COUNT).rev() {
        let source = if index == 1 {
            path.to_path_buf()
        } else {
            path.with_file_name(format!("{file_name}.{}", index - 1))
        };
        let destination = path.with_file_name(format!("{file_name}.{index}"));
        if !source.exists() {
            continue;
        }
        if destination.exists() {
            fs::remove_file(&destination)
                .with_context(|| format!("删除旧日志备份失败: {}", destination.display()))?;
        }
        fs::rename(&source, &destination).with_context(|| {
            format!(
                "轮转持久化日志失败: {} -> {}",
                source.display(),
                destination.display()
            )
        })?;
    }
    Ok(())
}

fn is_application_target(target: &str) -> bool {
    target != UI_MIRROR_TARGET
        && (is_crate_target(target, "valstretch") || is_crate_target(target, "vs"))
}

fn is_crate_target(target: &str, crate_name: &str) -> bool {
    target == crate_name
        || target
            .strip_prefix(crate_name)
            .is_some_and(|suffix| suffix.starts_with("::"))
}

#[cfg(test)]
mod tests {
    use super::{
        is_application_target, rotate_log_if_needed, PersistentLogFile, RuntimeLogBuffer,
        RuntimeLogEntry, RuntimeLogger, UI_MIRROR_TARGET,
    };
    use log::{Level, Log, Metadata, Record};
    use std::fs;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    struct RecordingLogger {
        messages: Arc<Mutex<Vec<String>>>,
    }

    impl Log for RecordingLogger {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            true
        }

        fn log(&self, record: &Record<'_>) {
            self.messages
                .lock()
                .expect("测试日志互斥锁损坏（持锁线程 panic）")
                .push(format!("{}:{}", record.level(), record.args()));
        }

        fn flush(&self) {}
    }

    #[test]
    fn application_targets_are_captured_without_requeueing_ui_mirror() {
        assert!(is_application_target("valstretch"));
        assert!(is_application_target("valstretch::tray_win"));
        assert!(is_application_target("vs"));
        assert!(is_application_target("vs::monitor"));
        assert!(!is_application_target(UI_MIRROR_TARGET));
        assert!(!is_application_target("icu_provider"));
    }

    #[test]
    fn buffer_drains_in_order_exactly_once() {
        let buffer = RuntimeLogBuffer::default();
        buffer.push(RuntimeLogEntry {
            timestamp: "12:00:00".to_string(),
            level: Level::Warn,
            message: "first".to_string(),
        });
        buffer.push(RuntimeLogEntry {
            timestamp: "12:00:01".to_string(),
            level: Level::Error,
            message: "second".to_string(),
        });

        let entries = buffer.drain();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].message, "first");
        assert_eq!(entries[1].message, "second");
        assert!(buffer.drain().is_empty());
    }

    #[test]
    fn logger_sends_all_records_to_terminal_and_only_application_records_to_ui() {
        let terminal_messages = Arc::new(Mutex::new(Vec::new()));
        let buffer = RuntimeLogBuffer::default();
        let file_path = std::env::temp_dir().join(format!(
            "valstretch-runtime-log-test-{}-{}.log",
            std::process::id(),
            chrono::Local::now()
                .timestamp_nanos_opt()
                .unwrap_or_default()
        ));
        let logger = RuntimeLogger {
            terminal: Box::new(RecordingLogger {
                messages: terminal_messages.clone(),
            }),
            buffer: buffer.clone(),
            file: Mutex::new(PersistentLogFile::open(&file_path).unwrap()),
            file_error_reported: AtomicBool::new(false),
        };

        logger.log(
            &Record::builder()
                .args(format_args!("driver warning"))
                .level(Level::Warn)
                .target("valstretch")
                .build(),
        );
        logger.log(
            &Record::builder()
                .args(format_args!("runtime event"))
                .level(Level::Info)
                .target(UI_MIRROR_TARGET)
                .build(),
        );

        assert_eq!(
            *terminal_messages
                .lock()
                .expect("测试日志互斥锁损坏（持锁线程 panic）"),
            ["WARN:driver warning", "INFO:runtime event"]
        );
        let ui_entries = buffer.drain();
        assert_eq!(ui_entries.len(), 1);
        assert_eq!(ui_entries[0].level, Level::Warn);
        assert_eq!(ui_entries[0].message, "driver warning");
        drop(logger);
        fs::remove_file(file_path).unwrap();
    }

    #[test]
    fn persistent_log_writes_target_and_message_to_disk() {
        let path = std::env::temp_dir().join(format!(
            "valstretch-runtime-log-persist-{}-{}.log",
            std::process::id(),
            chrono::Local::now()
                .timestamp_nanos_opt()
                .unwrap_or_default()
        ));
        let mut file = PersistentLogFile::open(&path).unwrap();
        file.write_record(
            &Record::builder()
                .args(format_args!("persistent message"))
                .level(Level::Error)
                .target("vs::monitor")
                .build(),
        )
        .unwrap();
        drop(file);
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("[ERROR] [vs::monitor] persistent message"));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn oversized_log_is_rotated_into_a_backup() {
        let path = std::env::temp_dir().join(format!(
            "valstretch-runtime-log-rotate-{}-{}.log",
            std::process::id(),
            chrono::Local::now()
                .timestamp_nanos_opt()
                .unwrap_or_default()
        ));
        fs::write(&path, b"123456789").unwrap();
        rotate_log_if_needed(&path, 4).unwrap();
        let backup =
            path.with_file_name(format!("{}.1", path.file_name().unwrap().to_string_lossy()));
        assert_eq!(fs::read_to_string(&backup).unwrap(), "123456789");
        assert!(!path.exists());
        fs::remove_file(backup).unwrap();
    }
}
