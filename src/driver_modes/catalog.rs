use anyhow::Result;

use super::DriverModeCatalog;

/// Catalog 层只负责取得当前主显示器会话并组装稳定模式目录；后端细节留在父模块。
pub(super) fn enumerate_primary_modes() -> Result<DriverModeCatalog> {
    super::enumerate_primary_modes_impl()
}
