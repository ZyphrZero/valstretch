//! 手动 custom mode 切换前的原始桌面模式持久化。

use crate::display::{self, AvailableDisplayMode, DisplayModeSnapshot};
use crate::display_target::RationalRefreshRate;
use crate::driver_modes;
use crate::monitor_disable_route::MonitorDisablePhase;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const STATE_SCHEMA_VERSION: u32 = 1;
const STATE_FILE_NAME: &str = "manual-display-state.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManualDisplayState {
    schema_version: u32,
    original: DisplayModeSnapshot,
}

pub fn load_saved_original() -> Result<Option<DisplayModeSnapshot>> {
    Ok(load_state_from_path(&state_path()?)?.map(|state| state.original))
}

pub fn switch_primary_mode(
    mode_id: &str,
    active_manual_monitor_transaction_id: Option<&str>,
) -> Result<DisplayModeSnapshot> {
    if mode_id.is_empty() {
        bail!("custom mode ID 不能为空");
    }
    if crate::monitor_disable_auto::has_pending_transaction()? {
        bail!("存在尚未恢复的 Monitor 自动事务，拒绝手动切换显示模式。请以管理员身份重新启动 ValStretch（启动时会自动完成恢复），或重新开启一次自动模式触发恢复，成功后再切换显示模式");
    }
    let pending_manual_monitor = crate::monitor_disable_route::load_pending_journal()?;
    ensure_manual_monitor_transaction_allows_switch(
        pending_manual_monitor
            .as_ref()
            .map(|journal| (journal.transaction_id.as_str(), journal.phase)),
        active_manual_monitor_transaction_id,
    )?;
    let catalog = driver_modes::enumerate_primary_modes()?;
    let matches = catalog
        .modes
        .iter()
        .filter(|mode| mode.id == mode_id)
        .collect::<Vec<_>>();
    let [target_mode] = matches.as_slice() else {
        bail!(
            "切换前 custom mode ID 应精确匹配 1 项，实际为 {}",
            matches.len()
        );
    };

    let current = display::get_display_mode(&catalog.target.gdi_device_name)?;
    let expected_frequency = round_refresh_rate(RationalRefreshRate {
        numerator: target_mode.refresh_numerator,
        denominator: target_mode.refresh_denominator,
    })?;
    if current.width == target_mode.width
        && current.height == target_mode.height
        && windows_frequency_matches(current.display_frequency, expected_frequency)
    {
        return Ok(current);
    }

    if target_mode.requires_custom_mode_publication() {
        driver_modes::ensure_primary_mode_published(mode_id)?;
    }

    let path = state_path()?;
    let state = match load_state_from_path(&path)? {
        Some(state) => {
            if !state
                .original
                .gdi_device_name
                .eq_ignore_ascii_case(&catalog.target.gdi_device_name)
            {
                bail!(
                    "已保存的原始模式属于 {}，当前主显示器为 {}；请先恢复原显示器",
                    state.original.gdi_device_name,
                    catalog.target.gdi_device_name
                );
            }
            state
        }
        None => {
            let state = ManualDisplayState {
                schema_version: STATE_SCHEMA_VERSION,
                original: current.clone(),
            };
            save_state_to_path(&path, &state)?;
            state
        }
    };

    let actual = match display::set_display_mode_for_device(
        &catalog.target.gdi_device_name,
        AvailableDisplayMode {
            width: target_mode.width,
            height: target_mode.height,
            bits_per_pixel: target_mode.bits_per_pixel,
            display_frequency: expected_frequency,
        },
    ) {
        Ok(actual) => actual,
        Err(error) => return rollback_failed_switch(&path, &state.original, error),
    };
    if !windows_frequency_matches(actual.display_frequency, expected_frequency) {
        return rollback_failed_switch(
            &path,
            &state.original,
            anyhow::anyhow!(
                "驱动切换后的实际刷新率为 {} Hz，目标 custom mode 为 {}",
                actual.display_frequency,
                target_mode.refresh_label
            ),
        );
    }
    Ok(actual)
}

fn ensure_manual_monitor_transaction_allows_switch(
    pending: Option<(&str, MonitorDisablePhase)>,
    active_transaction_id: Option<&str>,
) -> Result<()> {
    match (pending, active_transaction_id) {
        (None, None) => Ok(()),
        (Some((journal_id, MonitorDisablePhase::Active)), Some(active_id))
            if journal_id == active_id =>
        {
            Ok(())
        }
        (Some((journal_id, MonitorDisablePhase::Active)), Some(active_id)) => bail!(
            "手动 Monitor 事务 ID 不匹配：journal 为 {journal_id}，当前活动事务为 {active_id}；拒绝切换显示模式"
        ),
        (Some((_journal_id, phase)), Some(_active_id)) => bail!(
            "手动 Monitor 事务阶段为 {phase:?}，不是可应用显示模式的 active 阶段；拒绝切换显示模式"
        ),
        (Some(_), None) => bail!("存在尚未恢复的手动 Monitor 事务，拒绝切换显示模式"),
        (None, Some(active_id)) => bail!(
            "当前进程持有手动 Monitor 事务 {active_id}，但 journal 不存在；拒绝切换显示模式"
        ),
    }
}

pub fn restore_saved_original() -> Result<DisplayModeSnapshot> {
    let path = state_path()?;
    let state = load_state_from_path(&path)?.context("没有已保存的原始显示模式")?;
    display::restore_display_mode(&state.original)?;
    fs::remove_file(&path)
        .with_context(|| format!("原始模式已恢复，但删除状态文件失败: {}", path.display()))?;
    Ok(state.original)
}

fn rollback_failed_switch(
    path: &Path,
    original: &DisplayModeSnapshot,
    switch_error: anyhow::Error,
) -> Result<DisplayModeSnapshot> {
    match display::restore_display_mode(original) {
        Ok(()) => {
            fs::remove_file(path).with_context(|| {
                format!(
                    "切换失败且已恢复原始模式，但删除状态文件失败: {}",
                    path.display()
                )
            })?;
            Err(switch_error).context("切换 custom mode 失败；已恢复原始显示模式")
        }
        Err(restore_error) => bail!(
            "切换 custom mode 失败: {switch_error:#}；恢复原始显示模式也失败: {restore_error:#}"
        ),
    }
}

fn round_refresh_rate(refresh: RationalRefreshRate) -> Result<u32> {
    if refresh.denominator == 0 {
        bail!("custom mode 刷新率分母不能为 0");
    }
    let numerator = u64::from(refresh.numerator);
    let denominator = u64::from(refresh.denominator);
    let rounded = (numerator + denominator / 2) / denominator;
    let rounded = u32::try_from(rounded).context("custom mode 刷新率超出 u32")?;
    if rounded == 0 {
        bail!("custom mode 刷新率四舍五入后为 0 Hz");
    }
    Ok(rounded)
}

fn windows_frequency_matches(actual: u32, expected: u32) -> bool {
    actual == expected || actual.checked_add(1) == Some(expected)
}

fn state_path() -> Result<PathBuf> {
    dirs::config_dir()
        .map(|root| root.join("valstretch").join(STATE_FILE_NAME))
        .context("无法获取用户配置目录")
}

fn load_state_from_path(path: &Path) -> Result<Option<ManualDisplayState>> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("读取手动显示状态失败: {}", path.display()))?;
    let state: ManualDisplayState = serde_json::from_str(&text)
        .with_context(|| format!("解析手动显示状态失败: {}", path.display()))?;
    validate_state(&state)?;
    Ok(Some(state))
}

fn save_state_to_path(path: &Path, state: &ManualDisplayState) -> Result<()> {
    validate_state(state)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建手动显示状态目录失败: {}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(state).context("序列化手动显示状态失败")?;
    fs::write(path, text).with_context(|| format!("保存手动显示状态失败: {}", path.display()))
}

fn validate_state(state: &ManualDisplayState) -> Result<()> {
    if state.schema_version != STATE_SCHEMA_VERSION {
        bail!(
            "手动显示状态 schema 不兼容: expected {}, actual {}",
            STATE_SCHEMA_VERSION,
            state.schema_version
        );
    }
    state.original.validate()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_manual_monitor_transaction_allows_display_switch() {
        ensure_manual_monitor_transaction_allows_switch(
            Some(("transaction-1", MonitorDisablePhase::Active)),
            Some("transaction-1"),
        )
        .unwrap();
    }

    #[test]
    fn orphaned_manual_monitor_transaction_rejects_display_switch() {
        let error = ensure_manual_monitor_transaction_allows_switch(
            Some(("transaction-1", MonitorDisablePhase::Active)),
            None,
        )
        .unwrap_err();

        assert!(error.to_string().contains("尚未恢复"));
    }

    #[test]
    fn mismatched_manual_monitor_transaction_rejects_display_switch() {
        let error = ensure_manual_monitor_transaction_allows_switch(
            Some(("transaction-1", MonitorDisablePhase::Active)),
            Some("transaction-2"),
        )
        .unwrap_err();

        assert!(error.to_string().contains("事务 ID 不匹配"));
    }

    #[test]
    fn non_active_manual_monitor_transaction_rejects_display_switch() {
        let error = ensure_manual_monitor_transaction_allows_switch(
            Some(("transaction-1", MonitorDisablePhase::Prepared)),
            Some("transaction-1"),
        )
        .unwrap_err();

        assert!(error.to_string().contains("事务阶段"));
    }

    #[test]
    fn missing_manual_monitor_journal_rejects_active_identity() {
        let error = ensure_manual_monitor_transaction_allows_switch(None, Some("transaction-1"))
            .unwrap_err();

        assert!(error.to_string().contains("journal 不存在"));
    }

    fn temp_state_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "valstretch-manual-display-state-{name}-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn sample_state() -> ManualDisplayState {
        ManualDisplayState {
            schema_version: STATE_SCHEMA_VERSION,
            original: DisplayModeSnapshot {
                gdi_device_name: r"\\.\DISPLAY1".to_string(),
                width: 1920,
                height: 1080,
                bits_per_pixel: 32,
                display_frequency: 60,
                display_flags: 0,
                orientation: 0,
                fixed_output: 0,
                position_x: 0,
                position_y: 0,
            },
        }
    }

    #[test]
    fn state_round_trip_preserves_complete_display_mode() {
        let path = temp_state_path("round-trip");
        let state = sample_state();
        save_state_to_path(&path, &state).unwrap();
        assert_eq!(load_state_from_path(&path).unwrap(), Some(state));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_unknown_state_schema() {
        let mut state = sample_state();
        state.schema_version = 99;
        assert!(validate_state(&state)
            .unwrap_err()
            .to_string()
            .contains("schema"));
    }

    #[test]
    fn accepts_windows_lower_refresh_alias_only() {
        assert!(windows_frequency_matches(60, 60));
        assert!(windows_frequency_matches(59, 60));
        assert!(windows_frequency_matches(143, 144));
        assert!(!windows_frequency_matches(58, 60));
        assert!(!windows_frequency_matches(61, 60));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "creates, switches, restores, and deletes a primary-driver custom mode"]
    fn primary_driver_mode_lifecycle_probe() {
        let state_path = state_path().expect("resolve manual display state path");
        let registry_path = dirs::config_dir()
            .expect("resolve user config directory")
            .join("valstretch")
            .join("custom-mode-registry.json");
        assert!(
            !state_path.exists(),
            "refusing to overwrite an existing manual display state"
        );
        assert!(
            !registry_path.exists(),
            "refusing to overwrite an existing custom mode registry"
        );

        let before = driver_modes::enumerate_primary_modes().expect("enumerate before lifecycle");
        let original = display::get_display_mode(&before.target.gdi_device_name)
            .expect("read original display mode");
        assert!(
            !before
                .modes
                .iter()
                .any(|mode| mode.width == 1440 && mode.height == 1080),
            "probe mode already exists; refusing to take ownership"
        );

        let created =
            driver_modes::create_primary_modes(&[driver_modes::CustomModeRequest::new(1440, 1080)])
                .expect("create primary driver mode");
        let created_mode = created
            .catalog
            .modes
            .iter()
            .find(|mode| mode.width == 1440 && mode.height == 1080)
            .expect("created mode missing from catalog")
            .clone();
        let switch_result = switch_primary_mode(&created_mode.id, None);
        let saved_after_switch = load_saved_original();
        let restore_result = if state_path.exists() {
            restore_saved_original().map(Some)
        } else {
            Ok(None)
        };
        let after_restore = display::get_display_mode(&before.target.gdi_device_name);
        let delete_result = driver_modes::delete_primary_mode(&created_mode.id, false);

        if registry_path.exists() {
            let registry =
                fs::read_to_string(&registry_path).expect("read registry after lifecycle cleanup");
            let value: serde_json::Value =
                serde_json::from_str(&registry).expect("parse registry after lifecycle cleanup");
            assert_eq!(value["entries"].as_array().map(Vec::len), Some(0));
            fs::remove_file(&registry_path).expect("remove empty lifecycle registry");
        }

        let switched = switch_result.expect("switch to created custom mode");
        assert_eq!((switched.width, switched.height), (1440, 1080));
        assert_eq!(
            saved_after_switch.expect("load saved original"),
            Some(original.clone())
        );
        assert_eq!(
            restore_result.expect("restore original display mode"),
            Some(original.clone())
        );
        assert_eq!(after_restore.expect("read restored display mode"), original);
        let after_delete = delete_result.expect("delete lifecycle custom mode");
        assert!(!after_delete
            .catalog
            .modes
            .iter()
            .any(|mode| mode.id == created_mode.id));
        assert!(!state_path.exists());
        assert!(!registry_path.exists());
    }
}
