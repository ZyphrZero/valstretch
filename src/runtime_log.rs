//! 终端日志与应用内运行日志的统一分发。

use log::{Log, Metadata, Record, SetLoggerError};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// `push_log` 已直接写入 UI；使用独立 target 镜像到终端，避免再次进入 UI 队列。
pub const UI_MIRROR_TARGET: &str = "valstretch::ui_log";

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
            .expect("运行日志缓冲区互斥锁中毒")
            .push_back(entry);
    }

    pub fn drain(&self) -> Vec<RuntimeLogEntry> {
        self.entries
            .lock()
            .expect("运行日志缓冲区互斥锁中毒")
            .drain(..)
            .collect()
    }
}

struct RuntimeLogger {
    terminal: Box<dyn Log + Send + Sync>,
    buffer: RuntimeLogBuffer,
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
    }
}

/// 安装日志分发器，并返回供 UI 定期排空的接收缓冲区。
pub fn init(default_filter: &'static str) -> Result<RuntimeLogBuffer, SetLoggerError> {
    let terminal =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter))
            .build();
    let max_level = terminal.filter();
    let buffer = RuntimeLogBuffer::default();
    let logger = RuntimeLogger {
        terminal: Box::new(terminal),
        buffer: buffer.clone(),
    };

    log::set_boxed_logger(Box::new(logger))?;
    log::set_max_level(max_level);
    Ok(buffer)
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
        is_application_target, RuntimeLogBuffer, RuntimeLogEntry, RuntimeLogger, UI_MIRROR_TARGET,
    };
    use log::{Level, Log, Metadata, Record};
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
                .expect("测试日志互斥锁中毒")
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
        let logger = RuntimeLogger {
            terminal: Box::new(RecordingLogger {
                messages: terminal_messages.clone(),
            }),
            buffer: buffer.clone(),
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
            *terminal_messages.lock().expect("测试日志互斥锁中毒"),
            ["WARN:driver warning", "INFO:runtime event"]
        );
        let ui_entries = buffer.drain();
        assert_eq!(ui_entries.len(), 1);
        assert_eq!(ui_entries[0].level, Level::Warn);
        assert_eq!(ui_entries[0].message, "driver warning");
    }
}
