use anyhow::{Context, Result};
use std::path::Path;

use super::{validate_mode_order, validate_registry, CustomModeRegistry, DriverModeOrder};

pub(super) fn save_registry(path: &Path, registry: &CustomModeRegistry) -> Result<()> {
    validate_registry(registry)?;
    crate::atomic_file::write_json(path, registry)
        .with_context(|| format!("保存 custom mode registry 失败: {}", path.display()))
}

pub(super) fn save_mode_order(path: &Path, order: &DriverModeOrder) -> Result<()> {
    validate_mode_order(order)?;
    crate::atomic_file::write_json(path, order)
        .with_context(|| format!("保存 driver mode 排序失败: {}", path.display()))
}
