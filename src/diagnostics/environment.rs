use anyhow::Result;
use serde::Serialize;
use serde_json::{json, Value};

pub(super) fn probe<T: Serialize>(result: Result<T>) -> Value {
    match result {
        Ok(value) => json!({"status": "ok", "value": value}),
        Err(error) => json!({"status": "error", "error_chain": format!("{error:#}")}),
    }
}

pub(super) fn snapshot(stage: &str) -> Value {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    static CAPTURING: AtomicBool = AtomicBool::new(false);
    let started = chrono::Utc::now().to_rfc3339();
    let incomplete = |error: String| {
        json!({
            "schema_version":1,"stage":stage,"complete":false,"atomic":false,
            "capture_started_utc":started,"capture_finished_utc":chrono::Utc::now().to_rfc3339(),
            "capture_error":error,
        })
    };
    if CAPTURING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return incomplete("上一项只读探针仍在运行，本次跳过环境采集；请稍后重新导出，若持续出现请把现有报告交给开发者".into());
    }
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let owned_stage = stage.to_owned();
    let worker = std::thread::Builder::new()
        .name("diagnostic-probe".into())
        .spawn(move || {
            struct Release;
            impl Drop for Release {
                fn drop(&mut self) {
                    CAPTURING.store(false, Ordering::Release);
                }
            }
            let _release = Release;
            let _ = send.send(snapshot_now(&owned_stage));
        });
    if let Err(error) = worker {
        CAPTURING.store(false, Ordering::Release);
        return incomplete(format!(
            "启动只读诊断探针失败: {error}；请释放系统资源后重新导出"
        ));
    }
    // Foreign driver calls cannot be cancelled safely. At most one probe may remain
    // in flight; it never writes system state and cannot hold up recovery indefinitely.
    match receive.recv_timeout(Duration::from_secs(2)) {
        Ok(snapshot) => snapshot,
        Err(error) => incomplete(format!(
            "只读环境采集未在 2 秒内完成: {error}；已保留其他记录，请稍后重新导出"
        )),
    }
}

fn snapshot_now(stage: &str) -> Value {
    let started = chrono::Utc::now().to_rfc3339();
    let timer = std::time::Instant::now();
    let monitors = probe(crate::monitor_device::enumerate_present_monitors());
    let targets = crate::display_target::probe_diagnostic_display_targets();
    let mut displays = serde_json::Map::new();
    let mut complete = monitors["status"] == "ok";
    match targets {
        Ok(report) => {
            if !report.errors.is_empty() {
                complete = false;
                displays.insert("capture_errors".into(), json!(report.errors));
            }
            for target in report.targets {
                let current = probe(crate::display::get_display_mode(&target.gdi_device_name));
                let modes = probe(crate::display::enumerate_display_modes(
                    &target.gdi_device_name,
                ));
                complete &= current["status"] == "ok" && modes["status"] == "ok";
                complete &=
                    target.monitor.matched().is_some() && target.adapter.matched().is_some();
                // CCD identity is an observation key, never a recovery matching heuristic.
                let key = format!(
                    "{}:{}:{}:{}",
                    target.adapter_luid_high,
                    target.adapter_luid_low,
                    target.source_id,
                    target.target_id
                );
                let active_driver = probe(active_driver(&target));
                complete &= active_driver["status"] == "ok";
                displays.insert(
                    key,
                    json!({"identity": target, "desktop": current, "available_modes": modes,"active_driver":active_driver}),
                );
            }
        }
        Err(error) => {
            complete = false;
            displays.insert("capture_error".into(), json!(format!("{error:#}")));
        }
    }
    let drivers = probe(driver_installations());
    complete &= drivers["status"] == "ok";
    let mut snapshot = json!({
        "schema_version": 1, "stage": stage, "complete": complete,
        "capture_started_utc": started, "capture_finished_utc": chrono::Utc::now().to_rfc3339(),
        "duration_ms": timer.elapsed().as_millis(),
        "atomic": false,
        "coverage": "active CCD paths plus all present Monitor devnodes; driver registry includes installed adapters, possibly inactive",
        "state": {
            "os": probe(sysinfo::System::long_os_version().map_err(anyhow::Error::from)),
            "boot_time_unix_seconds": probe(sysinfo::System::boot_time().map_err(anyhow::Error::from)),
            "elevated": probe(crate::monitor_device::process_is_elevated()),
            "remote_session": remote_session(),
            "driver_installations": drivers,
            "monitors": monitors,
            "displays": displays,
        }
    });
    super::report::redact_value(&mut snapshot);
    snapshot
}

#[cfg(windows)]
fn remote_session() -> Value {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    json!(unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0)
}

#[cfg(not(windows))]
fn remote_session() -> Value {
    Value::Null
}

#[cfg(windows)]
fn driver_installations() -> Result<Value> {
    use anyhow::Context;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    use winreg::RegKey;
    let root = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .context("读取 Windows 显示适配器驱动登记失败")?;
    let mut adapters = serde_json::Map::new();
    for name in root.enum_keys() {
        let name = name.context("枚举显示适配器驱动登记失败")?;
        if name.len() != 4 || !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let key = root
            .open_subkey_with_flags(&name, KEY_READ | KEY_WOW64_64KEY)
            .with_context(|| format!("读取显卡驱动登记 {name} 失败"))?;
        let mut fields = serde_json::Map::new();
        for field in [
            "DriverDesc",
            "DriverVersion",
            "DriverDate",
            "ProviderName",
            "InfPath",
            "InfSection",
            "MatchingDeviceId",
        ] {
            let value = match key.get_value::<String, _>(field) {
                Ok(value) => json!(value),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Value::Null,
                Err(error) => json!({"error": error.to_string()}),
            };
            fields.insert(field.to_string(), value);
        }
        adapters.insert(name, Value::Object(fields));
    }
    Ok(Value::Object(adapters))
}

#[cfg(windows)]
fn active_driver(target: &crate::display_target::DisplayTargetProbe) -> Result<Value> {
    use anyhow::Context;
    use winreg::{
        enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY},
        RegKey,
    };
    let adapter = target
        .adapter
        .matched()
        .context("活动显示路径缺少精确适配器映射")?;
    let prefix = r"\Registry\Machine\";
    if !adapter
        .registry_key
        .get(..prefix.len())
        .is_some_and(|value| value.eq_ignore_ascii_case(prefix))
    {
        anyhow::bail!(
            "适配器 registry_key 不是 HKLM 路径: {}",
            adapter.registry_key
        );
    }
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            &adapter.registry_key[prefix.len()..],
            KEY_READ | KEY_WOW64_64KEY,
        )
        .with_context(|| format!("读取活动适配器驱动 {} 失败", adapter.registry_key))?;
    let version: String = key
        .get_value("DriverVersion")
        .context("读取活动适配器 DriverVersion 失败")?;
    Ok(json!({"registry_key":adapter.registry_key,"version":version}))
}

#[cfg(not(windows))]
fn active_driver(_target: &crate::display_target::DisplayTargetProbe) -> Result<Value> {
    anyhow::bail!("驱动诊断仅支持 Windows")
}

#[cfg(not(windows))]
fn driver_installations() -> Result<Value> {
    anyhow::bail!("驱动诊断仅支持 Windows")
}

#[cfg(windows)]
pub(super) fn file_version(path: &std::path::Path) -> Result<String> {
    use anyhow::{bail, Context};
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
    };
    let wide: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), None);
        if size == 0 {
            return Err(windows::core::Error::from_thread())
                .context("读取驱动组件版本资源大小失败");
        }
        let mut bytes = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wide.as_ptr()), None, size, bytes.as_mut_ptr().cast())
            .context("读取驱动组件版本资源失败")?;
        let mut ptr = std::ptr::null_mut();
        let mut length = 0;
        if !VerQueryValueW(bytes.as_ptr().cast(), w!("\\"), &mut ptr, &mut length).as_bool()
            || ptr.is_null()
            || length < std::mem::size_of::<VS_FIXEDFILEINFO>() as u32
        {
            bail!("驱动组件未返回完整 VS_FIXEDFILEINFO");
        }
        let info = std::ptr::read_unaligned(ptr.cast::<VS_FIXEDFILEINFO>());
        if info.dwSignature != 0xfeef04bd {
            bail!("驱动组件版本资源签名无效");
        }
        Ok(format!(
            "{}.{}.{}.{}",
            info.dwFileVersionMS >> 16,
            info.dwFileVersionMS & 0xffff,
            info.dwFileVersionLS >> 16,
            info.dwFileVersionLS & 0xffff
        ))
    }
}
