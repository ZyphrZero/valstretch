//! 驱动自定义模式的创建、复用登记、补发发布与删除工作流。

use anyhow::{bail, Context, Result};
use std::collections::HashSet;

use crate::custom_resolution::{self, CustomModeBackend};
use crate::display::{self, AvailableDisplayMode};

use super::catalog::{catalog_for_session, open_primary_session};
use super::store::{
    load_registry_from_path, reconcile_registry, register_reused_modes, registry_path,
    restore_nvidia_backends, save_registry_to_path, unregister_existing_mode, validate_registry,
};
use super::types::{
    round_refresh_rate, stable_mode_id, BackendMode, CreateModeOutcome, CreateModeResultItem,
    CreateModesResult, CustomModeDescriptor, CustomModeRequest, DeleteModeOutcome,
    DeleteModeResult, DriverModeCatalog, DriverModeDetails, RegistryEntry,
    ResolvedCustomModeRequest,
};

pub(super) fn create_primary_modes(requests: &[CustomModeRequest]) -> Result<CreateModesResult> {
    validate_requests(requests)?;
    let mut session = open_primary_session()?;
    let current_refresh_hz = round_refresh_rate(session.target.refresh_rate)?;
    let requests = resolve_requests(requests, current_refresh_hz)?;
    let available = display::enumerate_display_modes(&session.target.gdi_device_name)?;
    let (missing_requests, reused_modes) =
        partition_creation_requests(&requests, &available, session.bits_per_pixel);
    for mode in &reused_modes {
        display::validate_display_mode_for_device(&session.target.gdi_device_name, *mode)
            .with_context(|| {
                format!(
                    "驱动已有模式 {}x{} {}bpp @{}Hz 无法应用",
                    mode.width, mode.height, mode.bits_per_pixel, mode.display_frequency
                )
            })?;
    }
    let prepared = session.prepare_modes(&missing_requests)?;
    let registry_path = registry_path()?;
    let mut registry = load_registry_from_path(&registry_path)?;
    validate_registry(&registry)?;
    let registry_target = session.registry_target();
    registry_target.physical_monitor_key().context(
        "当前显示源没有 Monitor 物理路径，尚未登记或创建模式。请先在设备管理器启用显示器，确认连接正常后刷新列表，再重新添加分辨率",
    )?;
    crate::diagnostics::record(
        "mode_registry_before_enumeration",
        serde_json::json!({"target":registry_target,"registry":registry}),
    );
    let existing = session.enumerate_modes()?;
    reconcile_registry(&mut registry, &registry_target, &existing, &available);

    let mut created = Vec::with_capacity(prepared.len());
    for mode in prepared {
        match session.create_prepared(mode) {
            Ok(mode) => created.push(mode),
            Err(error) => {
                let rollback = session.rollback_modes(&created);
                return match rollback {
                    Ok(()) => Err(error).context("批量创建 custom mode 失败；本批次已回滚"),
                    Err(rollback_error) => bail!(
                        "批量创建 custom mode 失败: {error:#}；回滚也失败: {rollback_error:#}"
                    ),
                };
            }
        }
    }

    for mode in &created {
        registry.entries.push(RegistryEntry {
            target: registry_target.clone(),
            identity: mode.mode.identity(),
            nvidia_backend: mode.mode.nvidia_backend(),
        });
    }
    let reused_results = register_reused_modes(&mut registry, &registry_target, &reused_modes);
    if let Err(error) = save_registry_to_path(&registry_path, &registry) {
        let rollback = session.rollback_modes(&created);
        return match rollback {
            Ok(()) => Err(error).context("保存 custom mode 归属失败；本批次已回滚"),
            Err(rollback_error) => {
                bail!("保存 custom mode 归属失败: {error:#}；回滚也失败: {rollback_error:#}")
            }
        };
    }

    let mut modes = created
        .iter()
        .map(|mode| CreateModeResultItem {
            mode: DriverModeDetails::from_backend_mode(&mode.mode),
            outcome: if mode.windows_published {
                CreateModeOutcome::Created
            } else {
                CreateModeOutcome::CreatedWindowsUnpublished
            },
        })
        .collect::<Vec<_>>();
    modes.extend(reused_results);
    Ok(CreateModesResult {
        catalog: catalog_for_session(&mut session)?,
        modes,
    })
}

pub(super) fn ensure_primary_mode_published(mode_id: &str) -> Result<()> {
    if mode_id.is_empty() {
        bail!("custom mode ID 不能为空");
    }
    let mut session = open_primary_session()?;
    let registry = load_registry_from_path(&registry_path()?)?;
    validate_registry(&registry)?;
    let registry_target = session.registry_target();
    let mut modes = session.enumerate_modes()?;
    restore_nvidia_backends(&registry, &registry_target, &mut modes);
    let matches = modes
        .iter()
        .filter(|mode| stable_mode_id(&mode.identity()) == mode_id)
        .collect::<Vec<_>>();
    let [mode] = matches.as_slice() else {
        bail!(
            "发布前 custom mode ID 应精确匹配 1 项，实际为 {}",
            matches.len()
        );
    };
    let (width, height) = mode.dimensions();
    let display_frequency = round_refresh_rate(mode.refresh_rate())?;
    let windows_mode = AvailableDisplayMode {
        width,
        height,
        bits_per_pixel: session.bits_per_pixel,
        display_frequency,
    };
    let available = display::enumerate_display_modes(&session.target.gdi_device_name)?;
    if available.contains(&windows_mode) {
        return display::validate_display_mode_for_device(
            &session.target.gdi_device_name,
            windows_mode,
        );
    }

    match mode {
        BackendMode::Nvidia {
            fingerprint,
            backend,
        } => {
            let backend = resolve_nvidia_publication_backend(*backend);
            custom_resolution::publish_existing_custom_mode(fingerprint, backend).with_context(
                || format!("补发 NVIDIA 逻辑分辨率 {width}x{height}@{display_frequency}Hz 失败"),
            )?;
        }
        #[cfg(windows)]
        BackendMode::Amd(_) => bail!(
            "AMD custom mode {width}x{height}@{display_frequency}Hz 未发布到 Windows 模式目录"
        ),
    }

    display::validate_display_mode_for_device(&session.target.gdi_device_name, windows_mode)
        .with_context(|| {
            format!(
                "NVIDIA cache 已刷新，但 Windows 仍未发布 {width}x{height} {}bpp @{display_frequency}Hz",
                session.bits_per_pixel
            )
        })
}

pub(super) fn delete_primary_mode(
    mode_id: &str,
    confirm_external: bool,
) -> Result<DeleteModeResult> {
    if mode_id.is_empty() {
        bail!("显示模式 ID 不能为空");
    }
    let mut session = open_primary_session()?;
    let catalog = catalog_for_session(&mut session)?;
    let selected_mode = ensure_catalog_mode_deletable(&catalog, mode_id)?;
    let mode_details = DriverModeDetails::from_descriptor(&selected_mode);
    let registry_path = registry_path()?;
    let mut registry = load_registry_from_path(&registry_path)?;
    validate_registry(&registry)?;
    let registry_target = session.registry_target();

    if mode_id.starts_with("existing-") {
        unregister_existing_mode(&mut registry, &registry_target, mode_id)?;
        save_registry_to_path(&registry_path, &registry)
            .context("从 ValStretch 列表移除驱动已有模式失败")?;
        return Ok(DeleteModeResult {
            catalog: catalog_for_session(&mut session)?,
            outcome: DeleteModeOutcome::ExistingModeUnregistered,
            mode: mode_details,
        });
    }

    let mut modes = session.enumerate_modes()?;
    restore_nvidia_backends(&registry, &registry_target, &mut modes);
    let available = display::enumerate_display_modes(&session.target.gdi_device_name)?;
    reconcile_registry(&mut registry, &registry_target, &modes, &available);

    let matches = modes
        .iter()
        .filter(|mode| stable_mode_id(&mode.identity()) == mode_id)
        .collect::<Vec<_>>();
    let [mode] = matches.as_slice() else {
        bail!("custom mode ID 应精确匹配 1 项，实际为 {}", matches.len());
    };
    let identity = mode.identity();
    let owned_entry = registry.entries.iter().find(|entry| {
        entry.target.same_display_source(&registry_target) && entry.identity == identity
    });
    let owned = owned_entry.is_some();
    if !owned && !confirm_external {
        bail!("该 custom mode 不是由 ValStretch 创建，删除前需要用户确认");
    }

    let nvidia_backend = mode
        .nvidia_backend()
        .or_else(|| owned_entry.and_then(|entry| entry.nvidia_backend));
    let (deletion_backend, nvidia_backend_unknown) = if matches!(mode, BackendMode::Nvidia { .. }) {
        let (backend, unknown) = resolve_nvidia_deletion_backend(nvidia_backend);
        (Some(backend), unknown)
    } else {
        (None, false)
    };
    session
        .delete_mode(mode, deletion_backend)
        .with_context(|| {
            if nvidia_backend_unknown && owned {
                "该 ValStretch 旧记录 NVIDIA custom mode 缺少 backend 元数据；使用公开 NVAPI 精确删除驱动 catalog 失败。请在 NVIDIA Control Panel 手动删除该模式后刷新 ValStretch"
            } else if nvidia_backend_unknown {
                "该外部 NVIDIA custom mode 的创建来源未知；使用公开 NVAPI 精确删除驱动 catalog 失败。请在 NVIDIA Control Panel 手动删除该模式后刷新 ValStretch"
            } else {
                "删除 custom mode 失败；请根据底层驱动错误处理后刷新 ValStretch 再试"
            }
        })?;
    registry.entries.retain(|entry| {
        !(entry.target.same_display_source(&registry_target) && entry.identity == identity)
    });
    save_registry_to_path(&registry_path, &registry)
        .context("custom mode 已删除，但更新归属 registry 失败")?;
    Ok(DeleteModeResult {
        catalog: catalog_for_session(&mut session)?,
        outcome: resolve_delete_mode_outcome(owned, nvidia_backend_unknown),
        mode: mode_details,
    })
}

pub(super) fn resolve_delete_mode_outcome(
    owned: bool,
    nvidia_backend_unknown: bool,
) -> DeleteModeOutcome {
    match (owned, nvidia_backend_unknown) {
        (true, true) => DeleteModeOutcome::LegacyNvidiaCatalogDeleted,
        (false, true) => DeleteModeOutcome::UnknownNvidiaCatalogDeleted,
        (_, false) => DeleteModeOutcome::DriverCustomModeDeleted,
    }
}

pub(super) fn ensure_catalog_mode_deletable(
    catalog: &DriverModeCatalog,
    mode_id: &str,
) -> Result<CustomModeDescriptor> {
    let matches = catalog
        .modes
        .iter()
        .filter(|mode| mode.id == mode_id)
        .collect::<Vec<_>>();
    let [mode] = matches.as_slice() else {
        bail!(
            "删除前显示模式 ID 应精确匹配 1 项，实际为 {}",
            matches.len()
        );
    };
    if mode.is_active_on(&catalog.target) {
        bail!(
            "显示模式 {}x{} · {} 正在使用，不能删除或从列表移除；请先应用其他分辨率",
            mode.width,
            mode.height,
            mode.refresh_label
        );
    }
    Ok((*mode).clone())
}

pub(super) fn validate_requests(requests: &[CustomModeRequest]) -> Result<()> {
    if requests.is_empty() {
        bail!("至少选择一个待创建分辨率");
    }
    let mut seen = HashSet::with_capacity(requests.len());
    for request in requests {
        if request.width < 320 || request.height < 200 {
            bail!(
                "custom mode 分辨率过小: {}x{}",
                request.width,
                request.height
            );
        }
        if request.width > u16::MAX as u32 || request.height > u16::MAX as u32 {
            bail!(
                "custom mode 分辨率超出驱动接口范围: {}x{}",
                request.width,
                request.height
            );
        }
        if let Some(refresh_hz) = request.refresh_hz {
            if !(1..=1000).contains(&refresh_hz) {
                bail!("custom mode 刷新率必须在 1..=1000 Hz，当前为 {refresh_hz} Hz");
            }
        }
        if !seen.insert(*request) {
            bail!(
                "待创建列表包含重复模式: {}x{}",
                request.width,
                request.height
            );
        }
    }
    Ok(())
}

pub(super) fn resolve_requests(
    requests: &[CustomModeRequest],
    current_refresh_hz: u32,
) -> Result<Vec<ResolvedCustomModeRequest>> {
    if !(1..=1000).contains(&current_refresh_hz) {
        bail!("主显示器刷新率必须在 1..=1000 Hz，当前为 {current_refresh_hz} Hz");
    }

    let mut resolved = Vec::with_capacity(requests.len());
    let mut seen = HashSet::with_capacity(requests.len());
    for request in requests {
        let request = ResolvedCustomModeRequest {
            width: request.width,
            height: request.height,
            refresh_hz: request.refresh_hz.unwrap_or(current_refresh_hz),
        };
        if seen.insert(request) {
            resolved.push(request);
        }
    }
    Ok(resolved)
}

pub(super) fn available_mode_matches_request(
    mode: &AvailableDisplayMode,
    request: ResolvedCustomModeRequest,
    bits_per_pixel: u32,
) -> bool {
    mode.width == request.width
        && mode.height == request.height
        && mode.bits_per_pixel == bits_per_pixel
        && mode.display_frequency == request.refresh_hz
}

pub(super) fn partition_creation_requests(
    requests: &[ResolvedCustomModeRequest],
    available: &[AvailableDisplayMode],
    bits_per_pixel: u32,
) -> (Vec<ResolvedCustomModeRequest>, Vec<AvailableDisplayMode>) {
    let mut missing = Vec::new();
    let mut reused = Vec::new();
    for request in requests {
        match available
            .iter()
            .copied()
            .find(|mode| available_mode_matches_request(mode, *request, bits_per_pixel))
        {
            Some(mode) => reused.push(mode),
            None => missing.push(*request),
        }
    }
    (missing, reused)
}

pub(super) fn resolve_nvidia_publication_backend(
    backend: Option<CustomModeBackend>,
) -> CustomModeBackend {
    backend.unwrap_or(CustomModeBackend::NvApi)
}

pub(super) fn resolve_nvidia_deletion_backend(
    backend: Option<CustomModeBackend>,
) -> (CustomModeBackend, bool) {
    match backend {
        Some(backend) => (backend, false),
        None => (CustomModeBackend::NvApi, true),
    }
}
