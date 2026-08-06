use anyhow::{Context, Result};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 在目标文件所在目录写入临时文件并原子替换目标文件。
///
/// 目标文件在新内容完整写入并 `sync_all` 前不会被截断，因此关机或进程终止不会留下半截
/// JSON。失败时临时文件会被清理，原目标文件保持不变。
pub fn write(path: &Path, content: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("应用数据路径没有父目录: {}", path.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("创建应用数据目录失败: {}", parent.display()))?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("应用数据文件名不是有效 UTF-8: {}", path.display()))?;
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
            .with_context(|| format!("创建应用数据临时文件失败: {}", temp.display()))?;
        file.write_all(content)
            .with_context(|| format!("写入应用数据临时文件失败: {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("刷新应用数据临时文件失败: {}", temp.display()))?;
        drop(file);
        replace_file(&temp, path)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut content = serde_json::to_vec_pretty(value).context("序列化应用数据失败")?;
    content.push(b'\n');
    write(path, &content)
}

/// 把无法加载的文件移到同一目录下的唯一诊断文件，保留证据后再允许用户重置。
pub fn quarantine(path: &Path) -> Result<PathBuf> {
    if !path.is_file() {
        anyhow::bail!("待隔离的应用数据文件不存在: {}", path.display());
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .with_context(|| format!("应用数据文件名不是有效 UTF-8: {}", path.display()))?;
    let destination = path.with_file_name(format!(
        ".{name}.invalid-{}-{}",
        std::process::id(),
        write_nonce()
    ));
    fs::rename(path, &destination).with_context(|| {
        format!(
            "隔离损坏的应用数据失败: {} -> {}",
            path.display(),
            destination.display()
        )
    })?;
    Ok(destination)
}

fn write_nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

#[cfg(windows)]
fn replace_file(from: &Path, to: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let from = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let target = to.display().to_string();
    let to = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .with_context(|| format!("原子替换应用数据失败: {target}"))
    }
}

#[cfg(not(windows))]
fn replace_file(from: &Path, to: &Path) -> Result<()> {
    fs::rename(from, to).with_context(|| {
        format!(
            "原子替换应用数据失败: {} -> {}",
            from.display(),
            to.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "valstretch-atomic-{name}-{}-{}.json",
            std::process::id(),
            write_nonce()
        ))
    }

    #[test]
    fn replacement_preserves_complete_content_and_leaves_no_temp_file() {
        let path = temp_path("round-trip");
        write(&path, br#"{"version":1}"#).unwrap();
        write(&path, br#"{"version":2}"#).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"version":2}"#);
        let leftovers = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains("valstretch-atomic-round-trip")
            })
            .collect::<Vec<_>>();
        assert_eq!(leftovers.len(), 1);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn quarantine_preserves_invalid_content_under_a_diagnostic_name() {
        let path = temp_path("quarantine");
        let content = b"{truncated";
        write(&path, content).unwrap();

        let quarantined = quarantine(&path).unwrap();

        assert!(!path.exists());
        assert!(quarantined
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(".invalid-"));
        assert_eq!(fs::read(&quarantined).unwrap(), content);
        fs::remove_file(quarantined).unwrap();
    }
}
