//! 持久化系统事务共用的 journal 与父进程恢复看门狗。

use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
const WATCHDOG_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(Debug, Clone, Copy)]
pub(crate) struct WatchdogSpec {
    pub helper_arg: &'static str,
    pub ready_file_prefix: &'static str,
    pub label: &'static str,
}

pub(crate) struct JournalStore<'a> {
    path: &'a Path,
    label: &'static str,
}

impl<'a> JournalStore<'a> {
    pub(crate) fn new(path: &'a Path, label: &'static str) -> Self {
        Self { path, label }
    }

    pub(crate) fn load<T, V>(&self, validate: V) -> Result<Option<T>>
    where
        T: DeserializeOwned,
        V: FnOnce(&T) -> Result<()>,
    {
        if !self.path.exists() {
            return Ok(None);
        }
        let content = fs::read_to_string(self.path)
            .with_context(|| format!("读取{}失败: {}", self.label, self.path.display()))?;
        let value = serde_json::from_str::<T>(&content)
            .with_context(|| format!("解析{}失败: {}", self.label, self.path.display()))?;
        validate(&value)
            .with_context(|| format!("校验{}失败: {}", self.label, self.path.display()))?;
        Ok(Some(value))
    }

    pub(crate) fn save<T, V>(&self, value: &T, validate: V) -> Result<()>
    where
        T: Serialize,
        V: FnOnce(&T) -> Result<()>,
    {
        validate(value)
            .with_context(|| format!("拒绝写入无效的{}: {}", self.label, self.path.display()))?;
        let mut content = serde_json::to_vec_pretty(value)
            .with_context(|| format!("序列化{}失败", self.label))?;
        content.push(b'\n');
        // Preserve each phase even after the recovery journal is removed on success.
        let diagnostic = match serde_json::to_value(value) {
            Ok(value) => value,
            Err(error) => {
                crate::diagnostics::record(
                    "journal_diagnostic_error",
                    serde_json::json!({"error":error.to_string()}),
                );
                return write_atomic(self.path, &content, self.label);
            }
        };
        let transaction_id = diagnostic
            .get("transaction_id")
            .and_then(|value| value.as_str());
        let _scope = transaction_id.map(crate::diagnostics::transaction);
        crate::diagnostics::record(
            "journal_save_begin",
            serde_json::json!({"file": self.path.file_name(), "journal": diagnostic}),
        );
        crate::diagnostics::observe(
            "journal_save",
            serde_json::json!({"file": self.path.file_name()}),
            || write_atomic(self.path, &content, self.label),
        )
    }

    pub(crate) fn remove(&self) -> Result<()> {
        fs::remove_file(self.path)
            .with_context(|| format!("删除已恢复的{}失败: {}", self.label, self.path.display()))
    }
}

pub(crate) fn transaction_id() -> String {
    format!("{}-{}", std::process::id(), write_nonce())
}

pub(crate) fn valid_transaction_id(value: &str) -> bool {
    let Some((pid, nanos)) = value.split_once('-') else {
        return false;
    };
    !pid.is_empty()
        && !nanos.is_empty()
        && pid.bytes().all(|byte| byte.is_ascii_digit())
        && nanos.bytes().all(|byte| byte.is_ascii_digit())
}

pub(crate) fn start_watchdog(
    journal_path: &Path,
    transaction_id: &str,
    spec: WatchdogSpec,
) -> Result<()> {
    let _scope = crate::diagnostics::transaction(transaction_id);
    crate::diagnostics::observe(
        "watchdog_start",
        serde_json::json!({"parent_pid":std::process::id(),"journal":journal_path,"helper":spec.helper_arg}),
        || start_watchdog_impl(journal_path, transaction_id, spec),
    ).with_context(|| format!("{}未确认就绪，尚未开始本次设备切换。请检查 ValStretch 启动是否被安全软件拦截及数据目录是否可写，处理后完全退出游戏并重启 ValStretch 再试；持续失败请导出诊断报告核对子进程与握手记录", spec.label))
}

pub(crate) fn run_watchdog<F>(
    parent_pid: u32,
    journal_path: &Path,
    transaction_id: &str,
    spec: WatchdogSpec,
    restore: F,
) -> Result<()>
where
    F: FnOnce() -> Result<()>,
{
    // Helpers enter before GUI/log initialization, so establish their own session.
    if let Err(error) = crate::diagnostics::init("recovery_watchdog") {
        eprintln!("无法初始化看门狗诊断: {error:#}；请检查应用数据目录权限和空间后重启应用。恢复仍继续执行");
    }
    let _scope = crate::diagnostics::transaction(transaction_id);
    crate::diagnostics::observe(
        "recovery_watchdog",
        serde_json::json!({"parent_pid":parent_pid,"journal":journal_path}),
        || run_watchdog_impl(parent_pid, journal_path, transaction_id, spec, restore),
    )
}

fn ready_path(journal_path: &Path, transaction_id: &str, spec: WatchdogSpec) -> Result<PathBuf> {
    if !valid_transaction_id(transaction_id) {
        bail!("无效的{}事务 ID", spec.label);
    }
    let parent = journal_path
        .parent()
        .with_context(|| format!("{}没有父目录: {}", spec.label, journal_path.display()))?;
    Ok(parent.join(format!(
        ".{}-{transaction_id}.ready",
        spec.ready_file_prefix
    )))
}

fn write_nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn write_atomic(path: &Path, content: &[u8], label: &str) -> Result<()> {
    use std::fs::OpenOptions;
    use std::io::Write;

    let parent = path
        .parent()
        .with_context(|| format!("{}没有父目录: {}", label, path.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("创建{}目录失败: {}", label, parent.display()))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("{}文件名不是有效 UTF-8: {}", label, path.display()))?;
    let temp = path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        write_nonce()
    ));
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .with_context(|| format!("创建临时{}失败: {}", label, temp.display()))?;
        file.write_all(content)
            .with_context(|| format!("写入临时{}失败: {}", label, temp.display()))?;
        file.sync_all()
            .with_context(|| format!("刷新临时{}失败: {}", label, temp.display()))?;
        drop(file);
        replace_file(&temp, path, label)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path, label: &str) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::thread;
    use std::time::{Duration, Instant};
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    const REPLACE_TIMEOUT: Duration = Duration::from_secs(2);
    const RETRY_INTERVAL: Duration = Duration::from_millis(10);
    const ACCESS_DENIED: u32 = 0x8007_0005;
    const SHARING_VIOLATION: u32 = 0x8007_0020;
    const LOCK_VIOLATION: u32 = 0x8007_0021;

    let from = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let to = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let deadline = Instant::now() + REPLACE_TIMEOUT;
    loop {
        match unsafe {
            MoveFileExW(
                PCWSTR(from.as_ptr()),
                PCWSTR(to.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(
                    error.code().0 as u32,
                    ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION
                ) && Instant::now() < deadline =>
            {
                thread::sleep(RETRY_INTERVAL);
            }
            Err(error) => return Err(error).with_context(|| format!("原子替换{}失败", label)),
        }
    }
}

#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path, label: &str) -> Result<()> {
    fs::rename(from, to).with_context(|| {
        format!(
            "原子替换{}失败: {} -> {}",
            label,
            from.display(),
            to.display()
        )
    })
}

#[cfg(windows)]
fn start_watchdog_impl(
    journal_path: &Path,
    transaction_id: &str,
    spec: WatchdogSpec,
) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::thread;
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ready_path = ready_path(journal_path, transaction_id, spec)?;
    if ready_path.exists() {
        bail!("{}就绪文件已存在: {}", spec.label, ready_path.display());
    }
    let executable = std::env::current_exe().context("无法获取当前 ValStretch 路径")?;
    crate::diagnostics::record(
        "watchdog_spawn_request",
        serde_json::json!({
            "executable":executable,"ready_path":ready_path,"timeout_ms":WATCHDOG_READY_TIMEOUT.as_millis(),
        }),
    );
    let mut child = Command::new(&executable)
        .arg(spec.helper_arg)
        .arg(std::process::id().to_string())
        .arg(transaction_id)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .with_context(|| format!("启动{}失败", spec.label))?;
    let started = Instant::now();
    let deadline = started + WATCHDOG_READY_TIMEOUT;
    crate::diagnostics::record(
        "watchdog_spawned",
        serde_json::json!({"child_pid":child.id()}),
    );
    loop {
        if ready_path.exists() {
            let ready_id = fs::read_to_string(&ready_path).with_context(|| {
                format!("读取{}就绪文件失败: {}", spec.label, ready_path.display())
            })?;
            crate::diagnostics::record(
                "watchdog_ready_observed",
                serde_json::json!({
                    "child_pid":child.id(),"elapsed_ms":started.elapsed().as_millis(),
                    "ready_bytes":ready_id.len(),"transaction_matches":ready_id.trim()==transaction_id,
                }),
            );
            if ready_id.trim() != transaction_id {
                let _ = child.kill();
                bail!("{}就绪文件事务 ID 不匹配", spec.label);
            }
            fs::remove_file(&ready_path).with_context(|| {
                format!("删除{}就绪文件失败: {}", spec.label, ready_path.display())
            })?;
            return Ok(());
        }
        if let Some(status) = child
            .try_wait()
            .with_context(|| format!("读取{}进程状态失败", spec.label))?
        {
            crate::diagnostics::record(
                "watchdog_early_exit",
                serde_json::json!({
                    "child_pid":child.id(),"exit_code":status.code(),"elapsed_ms":started.elapsed().as_millis(),
                }),
            );
            bail!("{}在就绪前退出: {status}", spec.label);
        }
        if Instant::now() >= deadline {
            let killed = child.kill().map_err(|error| error.to_string());
            crate::diagnostics::record(
                "watchdog_ready_timeout",
                serde_json::json!({
                    "child_pid":child.id(),"ready_path":ready_path,"elapsed_ms":started.elapsed().as_millis(),"terminate_result":killed,
                }),
            );
            bail!(
                "等待{}就绪超时（{}ms，子进程 PID {}，握手文件 {}，终止结果 {killed:?}）",
                spec.label,
                started.elapsed().as_millis(),
                child.id(),
                ready_path.display()
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(not(windows))]
fn start_watchdog_impl(
    _journal_path: &Path,
    _transaction_id: &str,
    spec: WatchdogSpec,
) -> Result<()> {
    bail!("{}仅支持 Windows", spec.label)
}

#[cfg(windows)]
fn run_watchdog_impl<F>(
    parent_pid: u32,
    journal_path: &Path,
    transaction_id: &str,
    spec: WatchdogSpec,
    restore: F,
) -> Result<()>
where
    F: FnOnce() -> Result<()>,
{
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::thread;
    use windows::Win32::Foundation::{CloseHandle, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    struct ProcessHandle(windows::Win32::Foundation::HANDLE);
    impl Drop for ProcessHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    if !valid_transaction_id(transaction_id) {
        bail!("无效的{}事务 ID", spec.label);
    }
    let parent = ProcessHandle(unsafe {
        OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid)
            .with_context(|| format!("{}无法打开父进程 PID {parent_pid}", spec.label))?
    });
    let ready_path = ready_path(journal_path, transaction_id, spec)?;
    if let Some(parent_dir) = ready_path.parent() {
        fs::create_dir_all(parent_dir)
            .with_context(|| format!("创建{}就绪目录失败: {}", spec.label, parent_dir.display()))?;
    }
    let mut ready = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&ready_path)
        .with_context(|| format!("创建{}就绪文件失败: {}", spec.label, ready_path.display()))?;
    ready
        .write_all(transaction_id.as_bytes())
        .with_context(|| format!("写入{}事务 ID 失败", spec.label))?;
    ready
        .sync_all()
        .with_context(|| format!("刷新{}就绪文件失败", spec.label))?;
    drop(ready);
    crate::diagnostics::record(
        "watchdog_waiting_for_parent",
        serde_json::json!({
            "parent_pid":parent_pid,"ready_path":ready_path,"journal":journal_path,
        }),
    );

    let mut restore = Some(restore);
    loop {
        if !journal_path.exists() {
            crate::diagnostics::record(
                "watchdog_journal_removed",
                serde_json::json!({"journal":journal_path}),
            );
            return Ok(());
        }
        let wait = unsafe { WaitForSingleObject(parent.0, 100) };
        if wait == WAIT_OBJECT_0 {
            crate::diagnostics::record(
                "watchdog_parent_exited",
                serde_json::json!({"parent_pid":parent_pid}),
            );
            return restore.take().expect("恢复闭包只能调用一次")();
        }
        if wait == WAIT_TIMEOUT {
            thread::yield_now();
            continue;
        }
        if wait == WAIT_FAILED {
            bail!("{}等待父进程 PID {parent_pid} 失败", spec.label);
        }
        bail!("{} WaitForSingleObject 返回未知状态 {}", spec.label, wait.0);
    }
}

#[cfg(not(windows))]
fn run_watchdog_impl<F>(
    _parent_pid: u32,
    _journal_path: &Path,
    _transaction_id: &str,
    spec: WatchdogSpec,
    _restore: F,
) -> Result<()>
where
    F: FnOnce() -> Result<()>,
{
    bail!("{}仅支持 Windows", spec.label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct SampleJournal {
        transaction_id: String,
        value: u32,
    }

    #[test]
    fn transaction_ids_are_path_safe() {
        assert!(valid_transaction_id("123-456789"));
        assert!(!valid_transaction_id("123-../../settings"));
        assert!(!valid_transaction_id("123\\456"));
        assert!(!valid_transaction_id(""));
    }

    #[test]
    fn journal_store_round_trips_and_validates() {
        let path = std::env::temp_dir().join(format!(
            "valstretch-recovery-store-{}.json",
            transaction_id()
        ));
        let store = JournalStore::new(&path, "测试 journal");
        let journal = SampleJournal {
            transaction_id: transaction_id(),
            value: 7,
        };
        store
            .save(&journal, |value| {
                if valid_transaction_id(&value.transaction_id) {
                    Ok(())
                } else {
                    bail!("无效事务 ID")
                }
            })
            .unwrap();
        let loaded = store
            .load::<SampleJournal, _>(|value| {
                if value.value == 7 {
                    Ok(())
                } else {
                    bail!("无效值")
                }
            })
            .unwrap()
            .unwrap();
        assert_eq!(loaded, journal);
        store.remove().unwrap();
    }
}
