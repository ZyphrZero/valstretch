//! 主显示器会话打开、稳定模式目录组装与自动模式解析。

use anyhow::{bail, Context, Result};
use std::collections::HashSet;
use std::time::Duration;

#[cfg(windows)]
use crate::amd_adl::AmdAdl;
use crate::display::{self, AvailableDisplayMode};
use crate::display_target::{self, DisplayTargetProbe, ProbeMapping, RationalRefreshRate};

use super::provisioning::{create_primary_modes, ensure_primary_mode_published};
use super::store::{
    apply_saved_mode_order, load_mode_order_from_path, load_registry_from_path, mode_order_path,
    reconcile_registry, registry_path, restore_nvidia_backends, save_registry_to_path,
    sort_modes_newest_first, validate_registry,
};
use super::types::{
    format_refresh_rate, round_refresh_rate, stable_mode_id, BackendMode, BackendSession,
    CustomModeDescriptor, CustomModeRegistry, CustomModeRequest, DriverDisplayTarget,
    DriverModeCatalog, ExistingModeIdentity, GpuVendor, ModeIdentity, PrimarySession,
    RegistryTarget, ResolvedDriverMode,
};
use super::{MONITOR_AUTO_GUIDE_HEIGHT, MONITOR_AUTO_GUIDE_WIDTH};

const STARTUP_DISPLAY_RETRY_INTERVAL: Duration = Duration::from_millis(500);
// 首次立即探测 + 16 次重试，总时长约 8 秒。
const STARTUP_DISPLAY_MAX_ATTEMPTS: usize = 17;

pub(super) fn enumerate_primary_modes() -> Result<DriverModeCatalog> {
    let mut session = open_primary_session()?;
    catalog_for_session(&mut session)
}

/// 登录后等待显示拓扑与显卡驱动就绪；仅用于启动初始化，交互刷新直接报错。
pub(super) fn enumerate_primary_modes_after_startup() -> Result<DriverModeCatalog> {
    retry_startup_display_probe(
        STARTUP_DISPLAY_MAX_ATTEMPTS,
        STARTUP_DISPLAY_RETRY_INTERVAL,
        enumerate_primary_modes,
        std::thread::sleep,
    )
}

pub(super) fn retry_startup_display_probe<T, Probe, Wait>(
    max_attempts: usize,
    retry_interval: Duration,
    mut probe: Probe,
    mut wait: Wait,
) -> Result<T>
where
    Probe: FnMut() -> Result<T>,
    Wait: FnMut(Duration),
{
    if max_attempts == 0 {
        bail!("启动显示器探测次数必须大于 0");
    }

    let mut last_error = None;
    for attempt in 1..=max_attempts {
        match probe() {
            Ok(value) => {
                if attempt > 1 {
                    log::info!("Windows 登录后的主显示器在第 {attempt} 次探测时就绪");
                }
                return Ok(value);
            }
            Err(error) => {
                log::debug!("Windows 登录后的第 {attempt} 次主显示器探测失败: {error:#}");
                last_error = Some(error);
            }
        }

        if attempt < max_attempts {
            wait(retry_interval);
        }
    }

    let error = last_error.expect("至少执行了一次启动显示器探测");
    Err(error).with_context(|| {
        format!(
            "Windows 登录后连续 {max_attempts} 次读取主显示器仍未成功（每 {}ms 按实际显示状态重试一次）。请等待 Windows 桌面和显卡驱动完成加载，确认显示器已连接并在 Windows“显示设置”中设为主显示器，然后点击主显示器右侧的刷新按钮重试；若仍失败，请更新显卡驱动并重启 Windows 后再试",
            retry_interval.as_millis()
        )
    })
}

/// 按稳定 ID 精确解析、发布并验证一个当前主显示器模式。
pub(super) fn resolve_primary_mode_for_auto(mode_id: &str) -> Result<ResolvedDriverMode> {
    if mode_id.is_empty() {
        bail!("自动目标模式 ID 不能为空");
    }
    let catalog = enumerate_primary_modes()?;
    let (resolved, requires_publication) = resolve_catalog_mode(&catalog, mode_id)?;
    if requires_publication {
        ensure_primary_mode_published(mode_id)?;
    }

    let refreshed = enumerate_primary_modes()?;
    let (verified, _) = resolve_catalog_mode(&refreshed, mode_id)?;
    if verified != resolved {
        bail!("模式发布前后身份发生变化: before={resolved:?}, after={verified:?}");
    }
    display::validate_display_mode_for_device(&verified.gdi_device_name, verified.display_mode)
        .with_context(|| format!("稳定模式 ID {mode_id} 未精确发布到 Windows 显示模式目录"))?;
    Ok(verified)
}

/// 按当前主显示器刷新率创建或复用 `1280x882` 引导模式，并返回稳定 ID。
pub(super) fn ensure_monitor_auto_guide_mode() -> Result<ResolvedDriverMode> {
    let result = create_primary_modes(&[CustomModeRequest::new(
        MONITOR_AUTO_GUIDE_WIDTH,
        MONITOR_AUTO_GUIDE_HEIGHT,
    )])?;
    let expected_frequency = round_refresh_rate(result.catalog.target.refresh_rate)?;
    let matches = result
        .catalog
        .modes
        .iter()
        .filter(|mode| {
            mode.width == MONITOR_AUTO_GUIDE_WIDTH
                && mode.height == MONITOR_AUTO_GUIDE_HEIGHT
                && rounded_descriptor_frequency(mode).ok() == Some(expected_frequency)
        })
        .collect::<Vec<_>>();
    let [mode] = matches.as_slice() else {
        bail!(
            "1280x882 引导模式应按当前刷新率精确匹配 1 项，实际为 {}",
            matches.len()
        );
    };
    resolve_primary_mode_for_auto(&mode.id)
}

pub(super) fn resolve_catalog_mode(
    catalog: &DriverModeCatalog,
    mode_id: &str,
) -> Result<(ResolvedDriverMode, bool)> {
    let matches = catalog
        .modes
        .iter()
        .filter(|mode| mode.id == mode_id)
        .collect::<Vec<_>>();
    let [mode] = matches.as_slice() else {
        bail!("自动目标模式 ID 应精确匹配 1 项，实际为 {}", matches.len());
    };
    let display_frequency = rounded_descriptor_frequency(mode)?;
    Ok((
        ResolvedDriverMode {
            mode_id: mode.id.clone(),
            vendor: mode.vendor,
            gdi_device_name: catalog.target.gdi_device_name.clone(),
            display_mode: AvailableDisplayMode {
                width: mode.width,
                height: mode.height,
                bits_per_pixel: mode.bits_per_pixel,
                display_frequency,
            },
            refresh_numerator: mode.refresh_numerator,
            refresh_denominator: mode.refresh_denominator,
        },
        mode.requires_custom_mode_publication(),
    ))
}

fn rounded_descriptor_frequency(mode: &CustomModeDescriptor) -> Result<u32> {
    round_refresh_rate(RationalRefreshRate {
        numerator: mode.refresh_numerator,
        denominator: mode.refresh_denominator,
    })
}

pub(super) fn open_primary_session() -> Result<PrimarySession> {
    let mut primary = display_target::probe_active_display_targets()?
        .into_iter()
        .filter(|target| target.is_primary && target.target_available)
        .collect::<Vec<_>>();
    let [probe] = primary.as_mut_slice() else {
        bail!(
            "Windows 当前应精确存在 1 条可用主显示路径，实际为 {}",
            primary.len()
        );
    };
    let probe = probe.clone();

    if let ProbeMapping::Matched(display_id) = probe.nvidia_display_id {
        return Ok(PrimarySession {
            target: public_target(&probe, GpuVendor::Nvidia),
            backend: BackendSession::Nvidia {
                display_id,
                depth: probe.bits_per_pixel,
            },
            bits_per_pixel: probe.bits_per_pixel,
        });
    }

    #[cfg(windows)]
    {
        let nvidia_error = match &probe.nvidia_display_id {
            ProbeMapping::Failed(error) => error.clone(),
            ProbeMapping::Matched(_) => unreachable!(),
        };
        display_target::require_amd_display_source(&probe).with_context(|| {
            format!("主显示器不是可用的 NVIDIA 目标（{nvidia_error}），AMD 显示源验证也失败")
        })?;
        let adl = AmdAdl::load().with_context(|| {
            format!("主显示器不是可用的 NVIDIA 目标（{nvidia_error}），加载 AMD ADL2 也失败")
        })?;
        let target = adl
            .primary_target(&probe.gdi_device_name)
            .with_context(|| {
                format!("主显示器不是可用的 NVIDIA 目标（{nvidia_error}），AMD 映射也失败")
            })?;
        Ok(PrimarySession {
            target: public_target(&probe, GpuVendor::Amd),
            backend: BackendSession::Amd { adl, target },
            bits_per_pixel: probe.bits_per_pixel,
        })
    }

    #[cfg(not(windows))]
    bail!("NVIDIA/AMD custom mode 管理仅支持 Windows")
}

fn public_target(probe: &DisplayTargetProbe, vendor: GpuVendor) -> DriverDisplayTarget {
    DriverDisplayTarget {
        vendor,
        gdi_device_name: probe.gdi_device_name.clone(),
        monitor_name: probe.monitor_friendly_name.clone(),
        current_width: probe.width,
        current_height: probe.height,
        refresh_rate: probe.refresh_rate,
        monitor_device_path: probe.monitor_device_path.clone(),
    }
}

pub(super) fn catalog_for_session(session: &mut PrimarySession) -> Result<DriverModeCatalog> {
    let registry_path = registry_path()?;
    let mut registry = load_registry_from_path(&registry_path)?;
    validate_registry(&registry)?;
    let registry_target = session.registry_target();
    crate::diagnostics::record(
        "mode_registry_before_enumeration",
        serde_json::json!({"target":registry_target,"registry":registry}),
    );
    let mut modes = session.enumerate_modes()?;
    restore_nvidia_backends(&registry, &registry_target, &mut modes);
    let available = display::enumerate_display_modes(&session.target.gdi_device_name)?;
    let before = registry.clone();
    let changed = reconcile_registry(&mut registry, &registry_target, &modes, &available);
    crate::diagnostics::record(
        "mode_catalog_observed",
        serde_json::json!({
            "target": registry_target,
            "registry_before": before,
            "driver_modes": modes.iter().map(BackendMode::identity).collect::<Vec<_>>(),
            "windows_modes": available,
            "registry_after": registry,
            "reconciled": changed,
        }),
    );
    if changed {
        save_registry_to_path(&registry_path, &registry)?;
    }

    let mut descriptors = modes
        .iter()
        .map(|mode| {
            let identity = mode.identity();
            let (width, height) = mode.dimensions();
            let refresh = mode.refresh_rate();
            let owned = registry.entries.iter().any(|entry| {
                entry.target.same_display_source(&registry_target) && entry.identity == identity
            });
            CustomModeDescriptor {
                id: stable_mode_id(&identity),
                vendor: session.target.vendor,
                width,
                height,
                bits_per_pixel: session.bits_per_pixel,
                refresh_numerator: refresh.numerator,
                refresh_denominator: refresh.denominator,
                refresh_label: format_refresh_rate(refresh),
                owned_by_valstretch: owned,
                registered_existing: false,
            }
        })
        .collect::<Vec<_>>();
    append_registered_existing_modes(
        &mut descriptors,
        &registry,
        &registry_target,
        &available,
        session.target.vendor,
    )?;
    ensure_unique_ids(&descriptors)?;
    sort_modes_newest_first(&mut descriptors, &registry, &registry_target);
    let saved_order = load_mode_order_from_path(&mode_order_path()?)?;
    apply_saved_mode_order(&mut descriptors, &saved_order);
    Ok(DriverModeCatalog {
        target: session.target.clone(),
        modes: descriptors,
    })
}

pub(super) fn append_registered_existing_modes(
    descriptors: &mut Vec<CustomModeDescriptor>,
    registry: &CustomModeRegistry,
    target: &RegistryTarget,
    available: &[AvailableDisplayMode],
    vendor: GpuVendor,
) -> Result<()> {
    for entry in registry
        .entries
        .iter()
        .filter(|entry| entry.target.same_display_source(target))
    {
        let ModeIdentity::Existing(identity) = &entry.identity else {
            continue;
        };
        let Some(mode) = available
            .iter()
            .find(|mode| ExistingModeIdentity::from(**mode) == *identity)
        else {
            continue;
        };
        let already_listed = descriptors.iter().any(|descriptor| {
            descriptor.width == mode.width
                && descriptor.height == mode.height
                && descriptor.bits_per_pixel == mode.bits_per_pixel
                && round_refresh_rate(RationalRefreshRate {
                    numerator: descriptor.refresh_numerator,
                    denominator: descriptor.refresh_denominator,
                })
                .is_ok_and(|frequency| frequency == mode.display_frequency)
        });
        if already_listed {
            continue;
        }
        let refresh = RationalRefreshRate {
            numerator: mode.display_frequency,
            denominator: 1,
        };
        descriptors.push(CustomModeDescriptor {
            id: stable_mode_id(&entry.identity),
            vendor,
            width: mode.width,
            height: mode.height,
            bits_per_pixel: mode.bits_per_pixel,
            refresh_numerator: refresh.numerator,
            refresh_denominator: refresh.denominator,
            refresh_label: format_refresh_rate(refresh),
            owned_by_valstretch: false,
            registered_existing: true,
        });
    }
    Ok(())
}

fn ensure_unique_ids(modes: &[CustomModeDescriptor]) -> Result<()> {
    let mut ids = HashSet::with_capacity(modes.len());
    for mode in modes {
        if !ids.insert(&mode.id) {
            bail!("custom mode 稳定 ID 发生冲突: {}", mode.id);
        }
    }
    Ok(())
}
