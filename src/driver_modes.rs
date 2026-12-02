//! 当前主显示器的 NVIDIA / AMD 自定义模式统一管理门面。

use anyhow::Result;

mod catalog;
mod provisioning;
mod store;
mod types;

#[cfg(test)]
mod tests;

pub const MONITOR_AUTO_GUIDE_WIDTH: u32 = 1280;
pub const MONITOR_AUTO_GUIDE_HEIGHT: u32 = 882;

pub use types::{
    CreateModeOutcome, CreateModeResultItem, CreateModesResult, CustomModeDescriptor,
    CustomModeRequest, DeleteModeOutcome, DeleteModeResult, DriverDisplayTarget, DriverModeCatalog,
    DriverModeDetails, GpuVendor, ResolvedDriverMode,
};

pub const fn is_monitor_auto_target_eligible(width: u32, height: u32) -> bool {
    width != MONITOR_AUTO_GUIDE_WIDTH || height != MONITOR_AUTO_GUIDE_HEIGHT
}

pub fn enumerate_primary_modes() -> Result<DriverModeCatalog> {
    catalog::enumerate_primary_modes()
}

pub fn enumerate_primary_modes_after_startup() -> Result<DriverModeCatalog> {
    catalog::enumerate_primary_modes_after_startup()
}

pub fn resolve_primary_mode_for_auto(mode_id: &str) -> Result<ResolvedDriverMode> {
    catalog::resolve_primary_mode_for_auto(mode_id)
}

pub fn ensure_monitor_auto_guide_mode() -> Result<ResolvedDriverMode> {
    catalog::ensure_monitor_auto_guide_mode()
}

pub fn save_primary_mode_order(mode_ids: &[String]) -> Result<()> {
    store::save_primary_mode_order(mode_ids)
}

pub fn create_primary_modes(requests: &[CustomModeRequest]) -> Result<CreateModesResult> {
    provisioning::create_primary_modes(requests)
}

pub fn ensure_primary_mode_published(mode_id: &str) -> Result<()> {
    provisioning::ensure_primary_mode_published(mode_id)
}

pub fn delete_primary_mode(mode_id: &str, confirm_external: bool) -> Result<DeleteModeResult> {
    provisioning::delete_primary_mode(mode_id, confirm_external)
}
