//! 手动 custom mode 切换前的原始桌面模式持久化。

use crate::display::{self, AvailableDisplayMode, DisplayModeSnapshot};
use crate::display_target::RationalRefreshRate;
use crate::driver_modes;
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

pub fn switch_primary_mode(mode_id: &str) -> Result<DisplayModeSnapshot> {
    if mode_id.is_empty() {
        bail!("custom mode ID 不能为空");
    }
    if crate::monitor_disable_auto::has_pending_transaction()? {
        bail!("存在尚未恢复的 Monitor 自动事务，拒绝手动切换显示模式");
    }
    if crate::monitor_disable_route::load_pending_journal()?.is_some() {
        bail!("存在尚未恢复的手动 Monitor 事务，拒绝切换显示模式");
    }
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

pub fn restore_saved_original() -> Result<DisplayModeSnapshot> {
    let path = state_path()?;
    let state = load_state_from_path(&path)?.context("没有已保存的原始显示模式")?;
    display::restore_display_mode(&state.original)?;
    fs::remove_file(&path)
        .with_context(|| format!("原始模式已恢复，但删除状态文件失败: {}", path.display()))?;
    Ok(state.original)
}

/// 将当前桌面模式确认为新的原始基准，并清除过期的手动显示事务。
///
/// 此操作不会切换显示模式。下一次手动切换或 Monitor 自动事务会重新从
/// 当前桌面模式建立完整快照。
pub fn adopt_current_mode_as_original() -> Result<DisplayModeSnapshot> {
    let path = state_path()?;
    let state = load_state_from_path(&path)?.context("没有待处理的手动显示模式事务")?;

    ensure_adoption_transactions_clear(
        crate::monitor_disable_route::load_pending_journal()?.is_some(),
        crate::monitor_disable_auto::has_pending_transaction()?,
    )?;
    let catalog = driver_modes::enumerate_primary_modes()?;
    if !state
        .original
        .gdi_device_name
        .eq_ignore_ascii_case(&catalog.target.gdi_device_name)
    {
        bail!(
            "当前主显示器为 {}，已保存的还原点属于 {}；拒绝清除其他显示源的还原点",
            catalog.target.gdi_device_name,
            state.original.gdi_device_name
        );
    }
    let current = display::get_display_mode(&catalog.target.gdi_device_name)?;

    // 显示查询与状态文件删除之间再次检查，避免覆盖刚开始的 Monitor 事务。
    ensure_adoption_transactions_clear(
        crate::monitor_disable_route::load_pending_journal()?.is_some(),
        crate::monitor_disable_auto::has_pending_transaction()?,
    )?;
    adopt_current_mode_at_path(&path, &current)
}

fn ensure_adoption_transactions_clear(
    manual_monitor_pending: bool,
    monitor_auto_pending: bool,
) -> Result<()> {
    if manual_monitor_pending {
        bail!("存在尚未恢复的手动 Monitor 事务，拒绝重设原始显示模式");
    }
    if monitor_auto_pending {
        bail!("存在尚未恢复的 Monitor 自动事务，拒绝重设原始显示模式");
    }
    Ok(())
}

fn adopt_current_mode_at_path(
    path: &Path,
    current: &DisplayModeSnapshot,
) -> Result<DisplayModeSnapshot> {
    current.validate()?;
    let state = load_state_from_path(path)?.context("没有待处理的手动显示模式事务")?;
    if !state
        .original
        .gdi_device_name
        .eq_ignore_ascii_case(&current.gdi_device_name)
    {
        bail!(
            "当前显示模式属于 {}，已保存的还原点属于 {}；拒绝清除其他显示源的还原点",
            current.gdi_device_name,
            state.original.gdi_device_name
        );
    }

    fs::remove_file(path)
        .with_context(|| format!("清除过期手动显示状态失败: {}", path.display()))?;
    Ok(current.clone())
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
    fn adopting_current_mode_deletes_state_without_changing_snapshot() {
        let path = temp_state_path("adopt-current");
        save_state_to_path(&path, &sample_state()).unwrap();
        let current = DisplayModeSnapshot {
            width: 2560,
            height: 1440,
            display_frequency: 239,
            fixed_output: 1,
            ..sample_state().original
        };

        let adopted = adopt_current_mode_at_path(&path, &current).unwrap();

        assert_eq!(adopted, current);
        assert!(!path.exists());
    }

    #[test]
    fn adopting_current_mode_requires_saved_state() {
        let path = temp_state_path("missing");
        let error = adopt_current_mode_at_path(&path, &sample_state().original).unwrap_err();

        assert!(error.to_string().contains("没有待处理"));
        assert!(!path.exists());
    }

    #[test]
    fn adopting_current_mode_rejects_other_display_and_preserves_state() {
        let path = temp_state_path("other-display");
        let state = sample_state();
        save_state_to_path(&path, &state).unwrap();
        let mut current = state.original.clone();
        current.gdi_device_name = r"\\.\DISPLAY2".to_string();

        let error = adopt_current_mode_at_path(&path, &current).unwrap_err();

        assert!(error.to_string().contains("其他显示源"));
        assert_eq!(load_state_from_path(&path).unwrap(), Some(state));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn adopting_current_mode_rejects_active_monitor_transactions() {
        assert!(ensure_adoption_transactions_clear(true, false)
            .unwrap_err()
            .to_string()
            .contains("手动 Monitor"));
        assert!(ensure_adoption_transactions_clear(false, true)
            .unwrap_err()
            .to_string()
            .contains("Monitor 自动"));
        ensure_adoption_transactions_clear(false, false).unwrap();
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
        let switch_result = switch_primary_mode(&created_mode.id);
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
