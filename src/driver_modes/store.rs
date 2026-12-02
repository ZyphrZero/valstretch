//! Custom mode 归属 registry 与模式排序持久化。

use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::app_paths;
use crate::display::AvailableDisplayMode;

use super::types::{
    stable_mode_id, BackendMode, CreateModeOutcome, CreateModeResultItem, CustomModeDescriptor,
    CustomModeRegistry, DriverModeDetails, DriverModeOrder, ExistingModeIdentity, ModeIdentity,
    RegistryEntry, RegistryTarget, MODE_ORDER_SCHEMA_VERSION, REGISTRY_SCHEMA_VERSION,
};

const REGISTRY_FILE_NAME: &str = "custom-mode-registry.json";
const MODE_ORDER_FILE_NAME: &str = "driver-mode-order.json";

pub(super) fn registry_path() -> Result<PathBuf> {
    app_paths::file(REGISTRY_FILE_NAME)
}

pub(super) fn mode_order_path() -> Result<PathBuf> {
    app_paths::file(MODE_ORDER_FILE_NAME)
}

pub(super) fn load_registry_from_path(path: &Path) -> Result<CustomModeRegistry> {
    if !path.exists() {
        return Ok(CustomModeRegistry::default());
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("读取 custom mode registry 失败: {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("解析 custom mode registry 失败: {}", path.display()))
}

pub(super) fn save_registry_to_path(path: &Path, registry: &CustomModeRegistry) -> Result<()> {
    validate_registry(registry)?;
    crate::atomic_file::write_json(path, registry)
        .with_context(|| format!("保存 custom mode registry 失败: {}", path.display()))
}

pub(super) fn load_mode_order_from_path(path: &Path) -> Result<DriverModeOrder> {
    if !path.exists() {
        return Ok(DriverModeOrder::default());
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("读取 driver mode 排序失败: {}", path.display()))?;
    let order = serde_json::from_str(&text)
        .with_context(|| format!("解析 driver mode 排序失败: {}", path.display()))?;
    validate_mode_order(&order)?;
    Ok(order)
}

pub(super) fn save_mode_order_to_path(path: &Path, order: &DriverModeOrder) -> Result<()> {
    validate_mode_order(order)?;
    crate::atomic_file::write_json(path, order)
        .with_context(|| format!("保存 driver mode 排序失败: {}", path.display()))
}

pub(super) fn save_primary_mode_order(mode_ids: &[String]) -> Result<()> {
    let order = DriverModeOrder {
        schema_version: MODE_ORDER_SCHEMA_VERSION,
        mode_ids: mode_ids.to_vec(),
    };
    save_mode_order_to_path(&mode_order_path()?, &order)
}

pub(super) fn validate_mode_order(order: &DriverModeOrder) -> Result<()> {
    if order.schema_version != MODE_ORDER_SCHEMA_VERSION {
        bail!(
            "driver mode 排序 schema 不兼容: expected {}, actual {}",
            MODE_ORDER_SCHEMA_VERSION,
            order.schema_version
        );
    }
    let mut unique = HashSet::with_capacity(order.mode_ids.len());
    for id in &order.mode_ids {
        if id.is_empty() {
            bail!("driver mode 排序包含空 ID");
        }
        if !unique.insert(id) {
            bail!("driver mode 排序包含重复 ID: {id}");
        }
    }
    Ok(())
}

pub(super) fn validate_registry(registry: &CustomModeRegistry) -> Result<()> {
    if registry.schema_version != REGISTRY_SCHEMA_VERSION {
        bail!(
            "custom mode registry schema 不兼容: expected {}, actual {}",
            REGISTRY_SCHEMA_VERSION,
            registry.schema_version
        );
    }
    for (index, entry) in registry.entries.iter().enumerate() {
        if entry.nvidia_backend.is_some() && !matches!(entry.identity, ModeIdentity::Nvidia(_)) {
            bail!("custom mode registry 仅允许 NVIDIA identity 携带 nvidia_backend");
        }
        if registry.entries[..index]
            .iter()
            .any(|previous| previous.target == entry.target && previous.identity == entry.identity)
        {
            bail!("custom mode registry 包含重复归属项");
        }
    }
    Ok(())
}

pub(super) fn restore_nvidia_backends(
    registry: &CustomModeRegistry,
    target: &RegistryTarget,
    modes: &mut [BackendMode],
) {
    for mode in modes {
        let BackendMode::Nvidia {
            fingerprint,
            backend,
        } = mode
        else {
            continue;
        };
        if backend.is_some() {
            continue;
        }
        let identity = ModeIdentity::Nvidia(fingerprint.clone());
        *backend = registry
            .entries
            .iter()
            .find(|entry| entry.target.same_display_source(target) && entry.identity == identity)
            .and_then(|entry| entry.nvidia_backend);
    }
}

pub(super) fn reconcile_registry(
    registry: &mut CustomModeRegistry,
    target: &RegistryTarget,
    modes: &[BackendMode],
    available: &[AvailableDisplayMode],
) -> bool {
    let before = registry.entries.len();
    registry.entries.retain(|entry| {
        !entry.target.same_display_source(target)
            || match &entry.identity {
                ModeIdentity::Existing(identity) => available
                    .iter()
                    .any(|mode| ExistingModeIdentity::from(*mode) == *identity),
                _ => modes.iter().any(|mode| mode.identity() == entry.identity),
            }
    });
    registry.entries.len() != before
}

pub(super) fn register_reused_modes(
    registry: &mut CustomModeRegistry,
    target: &RegistryTarget,
    reused_modes: &[AvailableDisplayMode],
) -> Vec<CreateModeResultItem> {
    let mut results = Vec::with_capacity(reused_modes.len());
    for mode in reused_modes {
        let identity = ModeIdentity::Existing((*mode).into());
        if target.physical_monitor_key().is_some() {
            registry.entries.retain(|entry| {
                !(entry.identity == identity
                    && entry.target.vendor == target.vendor
                    && entry.target.physical_monitor_key().is_none()
                    && entry
                        .target
                        .gdi_device_name
                        .eq_ignore_ascii_case(&target.gdi_device_name))
            });
        }
        let entry = RegistryEntry {
            target: target.clone(),
            identity: identity.clone(),
            nvidia_backend: None,
        };
        let outcome = if registry
            .entries
            .iter()
            .any(|entry| entry.target.same_display_source(target) && entry.identity == identity)
        {
            CreateModeOutcome::AlreadyRegistered
        } else {
            registry.entries.push(entry);
            CreateModeOutcome::ExistingModeRegistered
        };
        results.push(CreateModeResultItem {
            mode: DriverModeDetails::from_available_mode(*mode),
            outcome,
        });
    }
    results
}

pub(super) fn unregister_existing_mode(
    registry: &mut CustomModeRegistry,
    target: &RegistryTarget,
    mode_id: &str,
) -> Result<()> {
    let matches = registry
        .entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            (entry.target.same_display_source(target)
                && matches!(entry.identity, ModeIdentity::Existing(_))
                && stable_mode_id(&entry.identity) == mode_id)
                .then_some(index)
        })
        .collect::<Vec<_>>();
    let [index] = matches.as_slice() else {
        bail!(
            "驱动已有模式 ID 应精确匹配 1 个 ValStretch 登记项，实际为 {}",
            matches.len()
        );
    };
    registry.entries.remove(*index);
    Ok(())
}

pub(super) fn sort_modes_newest_first(
    modes: &mut [CustomModeDescriptor],
    registry: &CustomModeRegistry,
    target: &RegistryTarget,
) {
    let registry_positions = registry
        .entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.target.same_display_source(target))
        .map(|(index, entry)| (stable_mode_id(&entry.identity), index))
        .collect::<HashMap<_, _>>();
    let discovery_positions = modes
        .iter()
        .enumerate()
        .map(|(index, mode)| (mode.id.clone(), index))
        .collect::<HashMap<_, _>>();

    modes.sort_by(
        |a, b| match (registry_positions.get(&a.id), registry_positions.get(&b.id)) {
            (Some(a), Some(b)) => b.cmp(a),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => discovery_positions[&b.id].cmp(&discovery_positions[&a.id]),
        },
    );
}

pub(super) fn apply_saved_mode_order(modes: &mut [CustomModeDescriptor], order: &DriverModeOrder) {
    let saved_positions = order
        .mode_ids
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect::<HashMap<_, _>>();

    // 新创建或新发现的模式不在保存顺序中，整体置顶。
    modes.sort_by(|a, b| {
        match (
            saved_positions.get(a.id.as_str()),
            saved_positions.get(b.id.as_str()),
        ) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Greater,
            (None, Some(_)) => std::cmp::Ordering::Less,
            (None, None) => std::cmp::Ordering::Equal,
        }
    });
}
