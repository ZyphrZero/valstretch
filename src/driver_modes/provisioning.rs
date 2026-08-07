use anyhow::Result;

use super::{CreateModesResult, CustomModeRequest, DeleteModeResult};

/// Provisioning 层集中暴露创建、发布和删除工作流，保持 crate 级公共函数兼容。
pub(super) fn create_primary_modes(requests: &[CustomModeRequest]) -> Result<CreateModesResult> {
    super::create_primary_modes_impl(requests)
}

pub(super) fn ensure_primary_mode_published(mode_id: &str) -> Result<()> {
    super::ensure_primary_mode_published_impl(mode_id)
}

pub(super) fn delete_primary_mode(
    mode_id: &str,
    confirm_external: bool,
) -> Result<DeleteModeResult> {
    super::delete_primary_mode_impl(mode_id, confirm_external)
}
