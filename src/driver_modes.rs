//! 当前主显示器的 NVIDIA/AMD 自定义模式管理。

use crate::app_paths;
use crate::custom_resolution::{
    self, CustomModeBackend, CustomModeFingerprint, CustomResolutionSpec, PreparedCustomMode,
};
use crate::display::{self, AvailableDisplayMode};
use crate::display_target::{self, DisplayTargetProbe, ProbeMapping, RationalRefreshRate};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(windows)]
use crate::amd_adl::{AmdAdl, AmdCustomMode, AmdDisplayTarget, AmdModeIdentity};

const REGISTRY_SCHEMA_VERSION: u32 = 1;
const REGISTRY_FILE_NAME: &str = "custom-mode-registry.json";
const MODE_ORDER_SCHEMA_VERSION: u32 = 1;
const MODE_ORDER_FILE_NAME: &str = "driver-mode-order.json";
const ACTIVE_MODE_REFRESH_TOLERANCE_HZ: f64 = 0.05;
const STARTUP_DISPLAY_RETRY_INTERVAL: Duration = Duration::from_millis(500);
// One immediate probe plus 16 condition checks keeps startup bounded to roughly eight seconds.
const STARTUP_DISPLAY_MAX_ATTEMPTS: usize = 17;
pub const MONITOR_AUTO_GUIDE_WIDTH: u32 = 1280;
pub const MONITOR_AUTO_GUIDE_HEIGHT: u32 = 882;

mod catalog;
mod provisioning;
mod store;

pub const fn is_monitor_auto_target_eligible(width: u32, height: u32) -> bool {
    width != MONITOR_AUTO_GUIDE_WIDTH || height != MONITOR_AUTO_GUIDE_HEIGHT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
}

impl GpuVendor {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverDisplayTarget {
    pub vendor: GpuVendor,
    pub gdi_device_name: String,
    pub monitor_name: String,
    pub current_width: u32,
    pub current_height: u32,
    pub refresh_rate: RationalRefreshRate,
    monitor_device_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CustomModeRequest {
    pub width: u32,
    pub height: u32,
    refresh_hz: Option<u32>,
}

impl CustomModeRequest {
    /// 创建跟随当前主显示器刷新率的模式请求，供预设分辨率使用。
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            refresh_hz: None,
        }
    }

    /// 创建使用明确整数刷新率的模式请求，供自定义分辨率使用。
    pub fn with_refresh_rate(width: u32, height: u32, refresh_hz: u32) -> Self {
        Self {
            width,
            height,
            refresh_hz: Some(refresh_hz),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ResolvedCustomModeRequest {
    width: u32,
    height: u32,
    refresh_hz: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomModeDescriptor {
    pub id: String,
    pub vendor: GpuVendor,
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: u32,
    pub refresh_numerator: u32,
    pub refresh_denominator: u32,
    pub refresh_label: String,
    pub owned_by_valstretch: bool,
    pub registered_existing: bool,
}

impl CustomModeDescriptor {
    pub(crate) fn requires_custom_mode_publication(&self) -> bool {
        !self.registered_existing
    }

    pub fn is_active_on(&self, target: &DriverDisplayTarget) -> bool {
        let Some(mode_refresh) = RationalRefreshRate {
            numerator: self.refresh_numerator,
            denominator: self.refresh_denominator,
        }
        .as_hz() else {
            return false;
        };
        let Some(target_refresh) = target.refresh_rate.as_hz() else {
            return false;
        };

        self.width == target.current_width
            && self.height == target.current_height
            && (mode_refresh - target_refresh).abs() <= ACTIVE_MODE_REFRESH_TOLERANCE_HZ
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverModeCatalog {
    pub target: DriverDisplayTarget,
    pub modes: Vec<CustomModeDescriptor>,
}

/// 自动路线精确应用所需的稳定模式身份和 Windows 显示模式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedDriverMode {
    pub mode_id: String,
    pub vendor: GpuVendor,
    pub gdi_device_name: String,
    pub display_mode: AvailableDisplayMode,
    pub refresh_numerator: u32,
    pub refresh_denominator: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateModesResult {
    pub catalog: DriverModeCatalog,
    pub modes: Vec<CreateModeResultItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateModeOutcome {
    Created,
    /// NVAPI 已将 custom mode 保存到驱动 catalog，但 Windows 尚未枚举该逻辑模式。
    /// 用户在 NVIDIA Control Panel 测试并保存后，ValStretch 可继续使用该登记项。
    CreatedWindowsUnpublished,
    ExistingModeRegistered,
    AlreadyRegistered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateModeResultItem {
    pub mode: DriverModeDetails,
    pub outcome: CreateModeOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverModeDetails {
    pub width: u32,
    pub height: u32,
    pub refresh_label: String,
}

impl DriverModeDetails {
    pub fn new(width: u32, height: u32, refresh_label: String) -> Self {
        Self {
            width,
            height,
            refresh_label,
        }
    }

    pub fn display_label(&self) -> String {
        format!("{}×{} · {}", self.width, self.height, self.refresh_label)
    }

    fn from_backend_mode(mode: &BackendMode) -> Self {
        let (width, height) = mode.dimensions();
        Self::new(width, height, format_refresh_rate(mode.refresh_rate()))
    }

    fn from_available_mode(mode: AvailableDisplayMode) -> Self {
        Self::new(
            mode.width,
            mode.height,
            format!("{} Hz", mode.display_frequency),
        )
    }

    fn from_descriptor(mode: &CustomModeDescriptor) -> Self {
        Self::new(mode.width, mode.height, mode.refresh_label.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteModeOutcome {
    DriverCustomModeDeleted,
    /// 来源未知的旧 NVIDIA 条目已从 NVAPI catalog 删除；CT cache 是否残留无法确认。
    LegacyNvidiaCatalogDeleted,
    /// 用户确认的外部 NVIDIA 模式已从 NVAPI catalog 删除；创建来源和 cache 状态未知。
    UnknownNvidiaCatalogDeleted,
    ExistingModeUnregistered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteModeResult {
    pub catalog: DriverModeCatalog,
    pub outcome: DeleteModeOutcome,
    pub mode: DriverModeDetails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct ExistingModeIdentity {
    width: u32,
    height: u32,
    bits_per_pixel: u32,
    display_frequency: u32,
}

impl From<AvailableDisplayMode> for ExistingModeIdentity {
    fn from(mode: AvailableDisplayMode) -> Self {
        Self {
            width: mode.width,
            height: mode.height,
            bits_per_pixel: mode.bits_per_pixel,
            display_frequency: mode.display_frequency,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "vendor", content = "mode", rename_all = "snake_case")]
enum ModeIdentity {
    Nvidia(CustomModeFingerprint),
    #[cfg(windows)]
    Amd(AmdModeIdentity),
    Existing(ExistingModeIdentity),
}

#[derive(Debug)]
enum BackendMode {
    Nvidia {
        fingerprint: CustomModeFingerprint,
        backend: Option<CustomModeBackend>,
    },
    #[cfg(windows)]
    Amd(AmdCustomMode),
}

impl BackendMode {
    fn identity(&self) -> ModeIdentity {
        match self {
            Self::Nvidia { fingerprint, .. } => ModeIdentity::Nvidia(fingerprint.clone()),
            #[cfg(windows)]
            Self::Amd(mode) => ModeIdentity::Amd(mode.identity()),
        }
    }

    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Nvidia { fingerprint, .. } => (fingerprint.width, fingerprint.height),
            #[cfg(windows)]
            Self::Amd(mode) => (mode.width, mode.height),
        }
    }

    fn refresh_rate(&self) -> RationalRefreshRate {
        match self {
            Self::Nvidia { fingerprint, .. } => RationalRefreshRate {
                numerator: fingerprint.physical_refresh_millihz,
                denominator: 1000,
            },
            #[cfg(windows)]
            Self::Amd(mode) => RationalRefreshRate {
                numerator: mode.refresh_hz,
                denominator: 1,
            },
        }
    }

    fn nvidia_backend(&self) -> Option<CustomModeBackend> {
        match self {
            Self::Nvidia { backend, .. } => *backend,
            #[cfg(windows)]
            Self::Amd(_) => None,
        }
    }
}

enum PreparedMode {
    Nvidia {
        spec: CustomResolutionSpec,
        expected: PreparedCustomMode,
    },
    #[cfg(windows)]
    Amd {
        width: u32,
        height: u32,
        refresh_hz: u32,
    },
}

enum BackendSession {
    Nvidia {
        display_id: u32,
        depth: u32,
    },
    #[cfg(windows)]
    Amd {
        adl: AmdAdl,
        target: AmdDisplayTarget,
    },
}

struct PrimarySession {
    target: DriverDisplayTarget,
    backend: BackendSession,
    bits_per_pixel: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryTarget {
    vendor: GpuVendor,
    gdi_device_name: String,
    // 物理显示器设备接口路径；非空时是跨会话稳定的归属键。Windows 在 Monitor
    // devnode 被禁用期间会清空该字段，此时只能退回 GDI 名称匹配。
    monitor_device_path: String,
}

impl RegistryTarget {
    /// 判断两条登记是否指向同一物理显示源。
    ///
    /// GDI 显示编号（`\\.\DISPLAYn`）在显示器被禁用再启用后会重新分配——Monitor
    /// 自动路线每局游戏都会触发该循环，因此它不能作为跨会话的归属键，否则已登记
    /// 的模式会在下一次启动后从列表中消失。两侧都记录了 Monitor 设备接口路径时以
    /// 它为准（同一台显示器接同一端口时稳定）；任一侧缺失时回退到 GDI 名称，保持
    /// 禁用过程中（Windows 清空路径）的匹配能力。
    fn same_display_source(&self, other: &Self) -> bool {
        self.vendor == other.vendor
            && match (self.physical_monitor_key(), other.physical_monitor_key()) {
                (Some(this), Some(that)) => this.eq_ignore_ascii_case(that),
                _ => self
                    .gdi_device_name
                    .eq_ignore_ascii_case(&other.gdi_device_name),
            }
    }

    fn physical_monitor_key(&self) -> Option<&str> {
        let path = self.monitor_device_path.trim();
        (!path.is_empty()).then_some(path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryEntry {
    target: RegistryTarget,
    identity: ModeIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nvidia_backend: Option<CustomModeBackend>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomModeRegistry {
    schema_version: u32,
    entries: Vec<RegistryEntry>,
}

struct CreatedBackendMode {
    mode: BackendMode,
    windows_published: bool,
}

impl Default for CustomModeRegistry {
    fn default() -> Self {
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DriverModeOrder {
    schema_version: u32,
    mode_ids: Vec<String>,
}

impl Default for DriverModeOrder {
    fn default() -> Self {
        Self {
            schema_version: MODE_ORDER_SCHEMA_VERSION,
            mode_ids: Vec::new(),
        }
    }
}

pub fn enumerate_primary_modes() -> Result<DriverModeCatalog> {
    catalog::enumerate_primary_modes()
}

fn enumerate_primary_modes_impl() -> Result<DriverModeCatalog> {
    let mut session = open_primary_session()?;
    catalog_for_session(&mut session)
}

/// Wait for the Windows display topology and vendor driver to become readable after sign-in.
///
/// Startup is the only caller that retries. Interactive refreshes still fail immediately so a
/// permanent device or driver problem is reported without making the user wait through the bound.
pub fn enumerate_primary_modes_after_startup() -> Result<DriverModeCatalog> {
    retry_startup_display_probe(
        STARTUP_DISPLAY_MAX_ATTEMPTS,
        STARTUP_DISPLAY_RETRY_INTERVAL,
        enumerate_primary_modes,
        std::thread::sleep,
    )
}

fn retry_startup_display_probe<T, Probe, Wait>(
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
///
/// 不按宽高或刷新率回退。ID 缺失、重复、显示源变化或 Windows 模式目录未发布均报错。
pub fn resolve_primary_mode_for_auto(mode_id: &str) -> Result<ResolvedDriverMode> {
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

/// Resolve the current GDI name for a pending Monitor transaction by its registered physical
/// monitor path. Both driver fingerprints and the exact Windows mode registered on reuse
/// identify that display. The GDI name in a journal may be reassigned after a Monitor cycle.
pub fn resolve_monitor_auto_recovery_gdi_device_name(
    guide_mode: &ResolvedDriverMode,
    target_mode: &ResolvedDriverMode,
) -> Result<String> {
    if guide_mode.vendor != target_mode.vendor
        || !guide_mode
            .gdi_device_name
            .eq_ignore_ascii_case(&target_mode.gdi_device_name)
    {
        bail!("待恢复的引导模式与目标模式不属于同一显示源");
    }

    let path = registry_path()?;
    let registry = load_registry_from_path(&path)
        .with_context(|| format!("读取显示模式物理归属记录失败: {}", path.display()))?;
    validate_registry(&registry)
        .with_context(|| format!("验证显示模式物理归属记录失败: {}", path.display()))?;
    let active_targets = display_target::probe_active_display_targets().context(
        "读取 Windows 当前活动显示路径失败；请确认显示器已连接并在 Windows 显示设置中可见",
    )?;

    resolve_monitor_auto_recovery_gdi_device_from(
        &registry,
        guide_mode,
        target_mode,
        &active_targets,
    )
}

fn resolve_monitor_auto_recovery_gdi_device_from(
    registry: &CustomModeRegistry,
    guide_mode: &ResolvedDriverMode,
    target_mode: &ResolvedDriverMode,
    active_targets: &[DisplayTargetProbe],
) -> Result<String> {
    if guide_mode.vendor != target_mode.vendor
        || !guide_mode
            .gdi_device_name
            .eq_ignore_ascii_case(&target_mode.gdi_device_name)
    {
        bail!("待恢复的引导模式与目标模式不属于同一显示源");
    }

    let guide_paths = registered_monitor_paths(registry, guide_mode)?;
    if guide_paths.is_empty() {
        bail!(
            "自动事务引导模式 {} 没有已登记的 Monitor 设备接口路径，无法确认原显示器。重启 Windows 无法补齐这份登记；请保留 monitor-disable-auto-transaction.json、custom-mode-registry.json 和运行日志，联系开发者核对原显示器身份并修复登记后，再启动 ValStretch 重试恢复，请勿删除恢复记录",
            guide_mode.mode_id
        );
    }

    let target_paths = registered_monitor_paths(registry, target_mode)?;
    let candidate_paths = if target_paths.is_empty() {
        guide_paths
    } else {
        guide_paths
            .intersection(&target_paths)
            .cloned()
            .collect::<HashSet<_>>()
    };
    if candidate_paths.is_empty() {
        bail!(
            "自动事务的引导模式 {} 与目标模式 {} 没有共同的物理显示器登记，无法确定恢复目标。请保留恢复记录，检查驱动和目标显示器后重启 Windows 再重试",
            guide_mode.mode_id,
            target_mode.mode_id
        );
    }

    let mut current = active_targets
        .iter()
        .filter(|target| {
            target.target_available
                && !target.monitor_device_path.trim().is_empty()
                && candidate_paths.contains(&target.monitor_device_path.to_ascii_uppercase())
                && !target.gdi_device_name.is_empty()
        })
        .map(|target| {
            (
                target.monitor_device_path.to_ascii_uppercase(),
                target.gdi_device_name.clone(),
            )
        })
        .collect::<Vec<_>>();
    current.sort_by(|left, right| {
        left.0.cmp(&right.0).then_with(|| {
            left.1
                .to_ascii_uppercase()
                .cmp(&right.1.to_ascii_uppercase())
        })
    });
    current.dedup_by(|left, right| {
        left.0.eq_ignore_ascii_case(&right.0) && left.1.eq_ignore_ascii_case(&right.1)
    });

    match current.as_slice() {
        [(_, gdi_device_name)] => Ok(gdi_device_name.clone()),
        [] => bail!(
            "Windows 当前活动显示路径中找不到自动事务登记的物理显示器（Monitor 路径：{}）。请确认该显示器已连接并在 Windows“设置 > 系统 > 显示”中可见；安装显卡驱动后若拓扑尚未就绪，请重启 Windows，再保留恢复记录并启动 ValStretch 重试",
            candidate_paths.into_iter().collect::<Vec<_>>().join("、")
        ),
        _ => {
            let matches = current
                .iter()
                .map(|(path, gdi)| format!("{gdi} ({path})"))
                .collect::<Vec<_>>()
                .join("、");
            bail!(
                "自动事务的物理显示器身份匹配到多个活动显示路径: {matches}。为避免恢复到错误显示器，ValStretch 未更改桌面模式；请在 Windows“设置 > 系统 > 显示”确认并整理显示器连接后重启 Windows，再启动 ValStretch 重试"
            );
        }
    }
}

fn registered_monitor_paths(
    registry: &CustomModeRegistry,
    mode: &ResolvedDriverMode,
) -> Result<HashSet<String>> {
    let windows_identity = ExistingModeIdentity::from(mode.display_mode);
    let entries = registry
        .entries
        .iter()
        .filter(|entry| {
            // Reuse registers existing-* even when the catalog exposes nvidia-*/amd-*.
            // Match the full Windows identity, including depth and frequency, as well as
            // the driver ID; the physical path still determines the recovery display.
            entry.target.vendor == mode.vendor
                && (stable_mode_id(&entry.identity) == mode.mode_id
                    || matches!(
                        &entry.identity,
                        ModeIdentity::Existing(identity) if *identity == windows_identity
                    ))
        })
        .collect::<Vec<_>>();
    let mut paths = HashSet::with_capacity(entries.len());
    let mut missing_path = false;
    for entry in entries {
        if let Some(path) = entry.target.physical_monitor_key() {
            paths.insert(path.to_ascii_uppercase());
        } else {
            // 旧版本或驱动重装期间可能留下没有物理路径的历史登记。
            // 只要同一模式仍有完整路径，就用完整路径确认显示器身份；
            // 只有所有登记都缺路径时才拒绝恢复。
            missing_path = true;
        }
    }
    if paths.is_empty() && missing_path {
        bail!(
            "自动事务模式 {} 的物理显示器登记缺少 Monitor 设备接口路径，不能安全重映射 GDI 编号。重启 Windows 无法补齐这份登记；请保留 monitor-disable-auto-transaction.json、custom-mode-registry.json 和运行日志，联系开发者核对原显示器身份并修复登记后，再启动 ValStretch 重试恢复，请勿删除恢复记录",
            mode.mode_id
        );
    }
    Ok(paths)
}

/// 按当前主显示器刷新率创建或复用 `1280x882` 引导模式，并返回稳定 ID。
pub fn ensure_monitor_auto_guide_mode() -> Result<ResolvedDriverMode> {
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

fn resolve_catalog_mode(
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

pub fn save_primary_mode_order(mode_ids: &[String]) -> Result<()> {
    let order = DriverModeOrder {
        schema_version: MODE_ORDER_SCHEMA_VERSION,
        mode_ids: mode_ids.to_vec(),
    };
    store::save_mode_order(&mode_order_path()?, &order)
}

pub fn create_primary_modes(requests: &[CustomModeRequest]) -> Result<CreateModesResult> {
    provisioning::create_primary_modes(requests)
}

fn create_primary_modes_impl(requests: &[CustomModeRequest]) -> Result<CreateModesResult> {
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

/// 确保所选 custom mode 已发布到 Windows 显示模式目录。
///
/// 旧版本可能只保存了 NVIDIA custom timing；这种模式会出现在 ValStretch 列表中，
/// 但 `EnumDisplaySettingsW` 看不到。应用前通过驱动的 unsupported-resolution cache
/// 补发一次即可修复。
pub fn ensure_primary_mode_published(mode_id: &str) -> Result<()> {
    provisioning::ensure_primary_mode_published(mode_id)
}

fn ensure_primary_mode_published_impl(mode_id: &str) -> Result<()> {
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
            // cache 发布不删除或接管 custom catalog。旧 registry 不含 backend 时按 NVAPI
            // 路径进入；若当前控制面板组件具备 cache 能力即可直接补发，否则返回手动指引。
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

pub fn delete_primary_mode(mode_id: &str, confirm_external: bool) -> Result<DeleteModeResult> {
    provisioning::delete_primary_mode(mode_id, confirm_external)
}

fn delete_primary_mode_impl(mode_id: &str, confirm_external: bool) -> Result<DeleteModeResult> {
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
        let (backend, legacy) = resolve_nvidia_deletion_backend(nvidia_backend);
        (Some(backend), legacy)
    } else {
        (None, false)
    };
    // NVAPI 精确删除的是刚刚枚举并匹配到的 catalog fingerprint，不会猜测 CT timing。
    // 对旧 CT 条目，unsupported-resolution cache 可能仍在，因此结果会明确要求用户检查。
    session
        .delete_mode(mode, deletion_backend)
        .with_context(|| {
            if nvidia_backend_unknown && owned {
                "旧 NVIDIA custom mode 没有 backend 元数据；使用公开 NVAPI 精确删除驱动 catalog 失败。请在 NVIDIA Control Panel 手动删除该模式后刷新 ValStretch"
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
        outcome: if nvidia_backend_unknown && owned {
            DeleteModeOutcome::LegacyNvidiaCatalogDeleted
        } else if nvidia_backend_unknown {
            DeleteModeOutcome::UnknownNvidiaCatalogDeleted
        } else {
            DeleteModeOutcome::DriverCustomModeDeleted
        },
        mode: mode_details,
    })
}

fn ensure_catalog_mode_deletable(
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

impl PrimarySession {
    fn registry_target(&self) -> RegistryTarget {
        RegistryTarget {
            vendor: self.target.vendor,
            gdi_device_name: self.target.gdi_device_name.clone(),
            monitor_device_path: self.target.monitor_device_path.clone(),
        }
    }

    fn enumerate_modes(&mut self) -> Result<Vec<BackendMode>> {
        match &mut self.backend {
            BackendSession::Nvidia { display_id, .. } => {
                custom_resolution::enumerate_custom_modes(*display_id).map(|modes| {
                    modes
                        .into_iter()
                        .map(|fingerprint| BackendMode::Nvidia {
                            fingerprint,
                            backend: None,
                        })
                        .collect()
                })
            }
            #[cfg(windows)]
            BackendSession::Amd { adl, target, .. } => adl
                .enumerate_modes(target)
                .map(|modes| modes.into_iter().map(BackendMode::Amd).collect()),
        }
    }

    fn prepare_modes(
        &mut self,
        requests: &[ResolvedCustomModeRequest],
    ) -> Result<Vec<PreparedMode>> {
        match &mut self.backend {
            BackendSession::Nvidia { display_id, depth } => requests
                .iter()
                .map(|request| {
                    let spec = CustomResolutionSpec::new(
                        request.width,
                        request.height,
                        *depth,
                        RationalRefreshRate {
                            numerator: request.refresh_hz,
                            denominator: 1,
                        },
                    );
                    let expected = custom_resolution::prepare_custom_mode(*display_id, spec)?;
                    Ok(PreparedMode::Nvidia { spec, expected })
                })
                .collect(),
            #[cfg(windows)]
            BackendSession::Amd { adl, target } => requests
                .iter()
                .map(|request| {
                    adl.validate_mode(target, request.width, request.height, request.refresh_hz)?;
                    Ok(PreparedMode::Amd {
                        width: request.width,
                        height: request.height,
                        refresh_hz: request.refresh_hz,
                    })
                })
                .collect(),
        }
    }

    fn create_prepared(&mut self, prepared: PreparedMode) -> Result<CreatedBackendMode> {
        let gdi_device_name = self.target.gdi_device_name.clone();
        let bits_per_pixel = self.bits_per_pixel;
        match (&mut self.backend, prepared) {
            (
                BackendSession::Nvidia { display_id, .. },
                PreparedMode::Nvidia { spec, expected },
            ) => {
                let actual = custom_resolution::create_and_apply_prepared_custom_mode(
                    *display_id,
                    spec,
                    &expected,
                )?;
                let backend = actual.backend;
                let fingerprint = actual.fingerprint;
                let display_frequency = round_refresh_rate(RationalRefreshRate {
                    numerator: fingerprint.physical_refresh_millihz,
                    denominator: 1000,
                })?;
                let windows_mode = AvailableDisplayMode {
                    width: fingerprint.width,
                    height: fingerprint.height,
                    bits_per_pixel,
                    display_frequency,
                };
                if let Err(error) =
                    display::validate_display_mode_for_device(&gdi_device_name, windows_mode)
                {
                    return match backend {
                        CustomModeBackend::NvApi => {
                            log::warn!(
                                "NVIDIA NVAPI custom mode 已保存但 Windows 尚未发布 {}x{}@{}Hz: {error:#}; \
                                 保留 catalog 与 registry，等待用户在 NVIDIA Control Panel 测试并保存",
                                fingerprint.width,
                                fingerprint.height,
                                display_frequency
                            );
                            Ok(CreatedBackendMode {
                                mode: BackendMode::Nvidia {
                                    fingerprint,
                                    backend: Some(backend),
                                },
                                windows_published: false,
                            })
                        }
                        CustomModeBackend::Ct => {
                            let cleanup = custom_resolution::delete_custom_mode(
                                *display_id,
                                &fingerprint,
                                backend,
                            );
                            match cleanup {
                                Ok(()) => Err(error).context(
                                    "NVIDIA CT custom timing 已保存，但逻辑分辨率未发布到 Windows；保存项已删除",
                                ),
                                Err(cleanup_error) => bail!(
                                    "NVIDIA CT custom timing 已保存，但逻辑分辨率未发布到 Windows: {error:#}；删除保存项也失败: {cleanup_error:#}"
                                ),
                            }
                        }
                    };
                }
                Ok(CreatedBackendMode {
                    mode: BackendMode::Nvidia {
                        fingerprint,
                        backend: Some(backend),
                    },
                    windows_published: true,
                })
            }
            #[cfg(windows)]
            (
                BackendSession::Amd { adl, target, .. },
                PreparedMode::Amd {
                    width,
                    height,
                    refresh_hz,
                },
            ) => adl
                .add_mode(target, width, height, refresh_hz)
                .map(|mode| CreatedBackendMode {
                    mode: BackendMode::Amd(mode),
                    windows_published: true,
                }),
            _ => bail!("准备阶段与应用阶段的 GPU vendor 不一致"),
        }
    }

    fn delete_mode(
        &mut self,
        mode: &BackendMode,
        nvidia_backend_override: Option<CustomModeBackend>,
    ) -> Result<()> {
        match (&mut self.backend, mode) {
            (
                BackendSession::Nvidia { display_id, .. },
                BackendMode::Nvidia {
                    fingerprint,
                    backend,
                },
            ) => {
                let backend = nvidia_backend_override.or(*backend).ok_or_else(|| anyhow::anyhow!(
                    "该 NVIDIA custom mode 的创建 backend 未知，无法安全选择删除接口；请在 NVIDIA Control Panel 手动删除该模式后刷新 ValStretch"
                ))?;
                custom_resolution::delete_custom_mode(*display_id, fingerprint, backend)
            }
            #[cfg(windows)]
            (BackendSession::Amd { adl, target, .. }, BackendMode::Amd(mode)) => {
                adl.delete_mode(target, mode)
            }
            _ => bail!("custom mode 与当前 GPU vendor 不一致"),
        }
    }

    fn rollback_modes(&mut self, modes: &[CreatedBackendMode]) -> Result<()> {
        let mut errors = Vec::new();
        for mode in modes.iter().rev() {
            if let Err(error) = self.delete_mode(&mode.mode, None) {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            bail!("{}", errors.join("；"))
        }
    }
}

fn catalog_for_session(session: &mut PrimarySession) -> Result<DriverModeCatalog> {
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
    // Capture exact timings and ownership before reconciliation can discard stale entries.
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

fn restore_nvidia_backends(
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

fn resolve_nvidia_publication_backend(backend: Option<CustomModeBackend>) -> CustomModeBackend {
    backend.unwrap_or(CustomModeBackend::NvApi)
}

fn resolve_nvidia_deletion_backend(
    backend: Option<CustomModeBackend>,
) -> (CustomModeBackend, bool) {
    match backend {
        Some(backend) => (backend, false),
        None => (CustomModeBackend::NvApi, true),
    }
}

fn open_primary_session() -> Result<PrimarySession> {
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

fn validate_requests(requests: &[CustomModeRequest]) -> Result<()> {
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

fn resolve_requests(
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
        // 预设与自定义项解析后完全相同时自动去重；不同刷新率仍是不同模式。
        if seen.insert(request) {
            resolved.push(request);
        }
    }
    Ok(resolved)
}

fn round_refresh_rate(refresh: RationalRefreshRate) -> Result<u32> {
    if refresh.denominator == 0 {
        bail!("主显示器刷新率分母不能为 0");
    }
    let numerator = u64::from(refresh.numerator);
    let denominator = u64::from(refresh.denominator);
    let rounded = (numerator + denominator / 2) / denominator;
    let rounded = u32::try_from(rounded).context("主显示器刷新率超出 u32")?;
    if rounded == 0 {
        bail!("主显示器刷新率四舍五入后为 0 Hz");
    }
    Ok(rounded)
}

fn append_registered_existing_modes(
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

fn available_mode_matches_request(
    mode: &AvailableDisplayMode,
    request: ResolvedCustomModeRequest,
    bits_per_pixel: u32,
) -> bool {
    mode.width == request.width
        && mode.height == request.height
        && mode.bits_per_pixel == bits_per_pixel
        && mode.display_frequency == request.refresh_hz
}

fn partition_creation_requests(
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

fn register_reused_modes(
    registry: &mut CustomModeRegistry,
    target: &RegistryTarget,
    reused_modes: &[AvailableDisplayMode],
) -> Vec<CreateModeResultItem> {
    let mut results = Vec::with_capacity(reused_modes.len());
    for mode in reused_modes {
        let identity = ModeIdentity::Existing((*mode).into());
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

fn format_refresh_rate(refresh: RationalRefreshRate) -> String {
    match round_refresh_rate(refresh) {
        Ok(refresh_hz) => format!("{refresh_hz} Hz"),
        Err(_) => "invalid".to_string(),
    }
}

fn stable_mode_id(identity: &ModeIdentity) -> String {
    let encoded = serde_json::to_vec(identity).expect("serializing ModeIdentity cannot fail");
    let hash = encoded.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    match identity {
        ModeIdentity::Nvidia(_) => format!("nvidia-{hash:016x}"),
        #[cfg(windows)]
        ModeIdentity::Amd(_) => format!("amd-{hash:016x}"),
        ModeIdentity::Existing(_) => format!("existing-{hash:016x}"),
    }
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

fn sort_modes_newest_first(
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

fn apply_saved_mode_order(modes: &mut [CustomModeDescriptor], order: &DriverModeOrder) {
    let saved_positions = order
        .mode_ids
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect::<HashMap<_, _>>();

    // 新创建或新发现的模式不在保存顺序中，保持默认创建顺序并整体置顶。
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

fn registry_path() -> Result<PathBuf> {
    app_paths::file(REGISTRY_FILE_NAME)
}

fn mode_order_path() -> Result<PathBuf> {
    app_paths::file(MODE_ORDER_FILE_NAME)
}

fn load_registry_from_path(path: &Path) -> Result<CustomModeRegistry> {
    if !path.exists() {
        return Ok(CustomModeRegistry::default());
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("读取 custom mode registry 失败: {}", path.display()))?;
    let registry = serde_json::from_str(&text)
        .with_context(|| format!("解析 custom mode registry 失败: {}", path.display()))?;
    Ok(registry)
}

fn save_registry_to_path(path: &Path, registry: &CustomModeRegistry) -> Result<()> {
    store::save_registry(path, registry)
}

fn load_mode_order_from_path(path: &Path) -> Result<DriverModeOrder> {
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

#[cfg(test)]
fn save_mode_order_to_path(path: &Path, order: &DriverModeOrder) -> Result<()> {
    store::save_mode_order(path, order)
}

fn validate_mode_order(order: &DriverModeOrder) -> Result<()> {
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

fn validate_registry(registry: &CustomModeRegistry) -> Result<()> {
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

fn reconcile_registry(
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

fn unregister_existing_mode(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_auto_guide_resolution_is_not_target_eligible() {
        assert!(!is_monitor_auto_target_eligible(1280, 882));
        assert!(is_monitor_auto_target_eligible(1280, 883));
        assert!(is_monitor_auto_target_eligible(1279, 882));
        assert!(is_monitor_auto_target_eligible(1980, 1440));
    }

    #[test]
    fn startup_display_retry_uses_fresh_probe_until_ready() {
        let mut attempts = 0;
        let mut waits = Vec::new();

        let result = retry_startup_display_probe(
            4,
            std::time::Duration::from_millis(500),
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(anyhow::anyhow!("显示驱动尚未就绪，第 {attempts} 次"))
                } else {
                    Ok("ready")
                }
            },
            |delay| waits.push(delay),
        )
        .unwrap();

        assert_eq!(result, "ready");
        assert_eq!(attempts, 3);
        assert_eq!(waits, vec![std::time::Duration::from_millis(500); 2]);
    }

    #[test]
    fn startup_display_retry_stops_at_the_bound_with_actionable_last_error() {
        let mut attempts = 0;

        let error = retry_startup_display_probe(
            3,
            std::time::Duration::from_millis(500),
            || {
                attempts += 1;
                Err::<(), _>(anyhow::anyhow!("第 {attempts} 次探测失败"))
            },
            |_| {},
        )
        .unwrap_err();
        let detail = format!("{error:#}");

        assert_eq!(attempts, 3);
        assert!(detail.contains("连续 3 次读取主显示器仍未成功"));
        assert!(detail.contains("第 3 次探测失败"));
        assert!(detail.contains("等待 Windows 桌面和显卡驱动完成加载"));
        assert!(detail.contains("点击主显示器右侧的刷新按钮重试"));
    }

    fn test_registry_target() -> RegistryTarget {
        RegistryTarget {
            vendor: GpuVendor::Nvidia,
            gdi_device_name: r"\\.\DISPLAY1".to_string(),
            monitor_device_path: "monitor-path".to_string(),
        }
    }

    fn registry_with_existing_mode(mode: AvailableDisplayMode) -> CustomModeRegistry {
        CustomModeRegistry {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: vec![RegistryEntry {
                target: test_registry_target(),
                identity: ModeIdentity::Existing(mode.into()),
                nvidia_backend: None,
            }],
        }
    }

    fn test_mode_descriptor(id: String, width: u32, height: u32) -> CustomModeDescriptor {
        CustomModeDescriptor {
            id,
            vendor: GpuVendor::Nvidia,
            width,
            height,
            bits_per_pixel: 32,
            refresh_numerator: 240,
            refresh_denominator: 1,
            refresh_label: "240 Hz".to_string(),
            owned_by_valstretch: true,
            registered_existing: false,
        }
    }

    fn test_driver_target(
        width: u32,
        height: u32,
        refresh_rate: RationalRefreshRate,
    ) -> DriverDisplayTarget {
        DriverDisplayTarget {
            vendor: GpuVendor::Nvidia,
            gdi_device_name: r"\\.\DISPLAY1".to_string(),
            monitor_name: "Test Monitor".to_string(),
            current_width: width,
            current_height: height,
            refresh_rate,
            monitor_device_path: "monitor-path".to_string(),
        }
    }

    #[test]
    fn rejects_duplicate_batch_requests() {
        let requests = [
            CustomModeRequest::new(1440, 1080),
            CustomModeRequest::new(1440, 1080),
        ];
        assert!(validate_requests(&requests)
            .unwrap_err()
            .to_string()
            .contains("重复"));
    }

    #[test]
    fn amd_refresh_rounding_is_explicit() {
        assert_eq!(
            round_refresh_rate(RationalRefreshRate {
                numerator: 60_000,
                denominator: 1_001,
            })
            .unwrap(),
            60
        );
        assert_eq!(
            round_refresh_rate(RationalRefreshRate {
                numerator: 143_500,
                denominator: 1_000,
            })
            .unwrap(),
            144
        );
    }

    #[test]
    fn refresh_labels_are_displayed_as_integers() {
        assert_eq!(
            format_refresh_rate(RationalRefreshRate {
                numerator: 239_992,
                denominator: 1_000,
            }),
            "240 Hz"
        );
        assert_eq!(
            format_refresh_rate(RationalRefreshRate {
                numerator: 143_500,
                denominator: 1_000,
            }),
            "144 Hz"
        );
    }

    #[test]
    fn default_mode_order_places_latest_registry_entry_first() {
        let target = test_registry_target();
        let older_identity = ModeIdentity::Existing(
            AvailableDisplayMode {
                width: 1440,
                height: 1080,
                bits_per_pixel: 32,
                display_frequency: 240,
            }
            .into(),
        );
        let newer_identity = ModeIdentity::Existing(
            AvailableDisplayMode {
                width: 1980,
                height: 1440,
                bits_per_pixel: 32,
                display_frequency: 240,
            }
            .into(),
        );
        let registry = CustomModeRegistry {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: vec![
                RegistryEntry {
                    target: target.clone(),
                    identity: older_identity.clone(),
                    nvidia_backend: None,
                },
                RegistryEntry {
                    target: target.clone(),
                    identity: newer_identity.clone(),
                    nvidia_backend: None,
                },
            ],
        };
        let older_id = stable_mode_id(&older_identity);
        let newer_id = stable_mode_id(&newer_identity);
        let mut modes = vec![
            test_mode_descriptor(older_id.clone(), 1440, 1080),
            test_mode_descriptor("nvidia-external".to_string(), 1280, 960),
            test_mode_descriptor(newer_id.clone(), 1980, 1440),
        ];

        sort_modes_newest_first(&mut modes, &registry, &target);

        assert_eq!(
            modes
                .iter()
                .map(|mode| mode.id.as_str())
                .collect::<Vec<_>>(),
            vec![newer_id.as_str(), older_id.as_str(), "nvidia-external"]
        );
    }

    #[test]
    fn saved_drag_order_is_preserved_and_new_modes_are_prepended() {
        let mut modes = vec![
            test_mode_descriptor("new".to_string(), 1980, 1440),
            test_mode_descriptor("older".to_string(), 1440, 1080),
            test_mode_descriptor("oldest".to_string(), 1280, 960),
        ];
        let order = DriverModeOrder {
            schema_version: MODE_ORDER_SCHEMA_VERSION,
            mode_ids: vec!["oldest".to_string(), "older".to_string()],
        };

        apply_saved_mode_order(&mut modes, &order);

        assert_eq!(
            modes
                .iter()
                .map(|mode| mode.id.as_str())
                .collect::<Vec<_>>(),
            vec!["new", "oldest", "older"]
        );
    }

    #[test]
    fn mode_order_round_trip_is_strict() {
        let path = std::env::temp_dir().join(format!(
            "valstretch-driver-mode-order-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let order = DriverModeOrder {
            schema_version: MODE_ORDER_SCHEMA_VERSION,
            mode_ids: vec!["newer".to_string(), "older".to_string()],
        };

        save_mode_order_to_path(&path, &order).unwrap();
        assert_eq!(load_mode_order_from_path(&path).unwrap(), order);
        fs::remove_file(&path).unwrap();

        let invalid = DriverModeOrder {
            schema_version: MODE_ORDER_SCHEMA_VERSION,
            mode_ids: vec!["duplicate".to_string(), "duplicate".to_string()],
        };
        assert!(validate_mode_order(&invalid)
            .unwrap_err()
            .to_string()
            .contains("重复"));
    }

    #[test]
    fn custom_refresh_override_is_resolved_per_mode() {
        let requests = [
            CustomModeRequest::new(1440, 1080),
            CustomModeRequest::with_refresh_rate(1280, 960, 144),
        ];

        assert_eq!(
            resolve_requests(&requests, 240).unwrap(),
            vec![
                ResolvedCustomModeRequest {
                    width: 1440,
                    height: 1080,
                    refresh_hz: 240,
                },
                ResolvedCustomModeRequest {
                    width: 1280,
                    height: 960,
                    refresh_hz: 144,
                },
            ]
        );
    }

    #[test]
    fn resolved_requests_deduplicate_only_the_same_refresh_rate() {
        let requests = [
            CustomModeRequest::new(1440, 1080),
            CustomModeRequest::with_refresh_rate(1440, 1080, 240),
            CustomModeRequest::with_refresh_rate(1440, 1080, 144),
        ];

        assert_eq!(
            resolve_requests(&requests, 240).unwrap(),
            vec![
                ResolvedCustomModeRequest {
                    width: 1440,
                    height: 1080,
                    refresh_hz: 240,
                },
                ResolvedCustomModeRequest {
                    width: 1440,
                    height: 1080,
                    refresh_hz: 144,
                },
            ]
        );
    }

    #[test]
    fn rejects_custom_refresh_outside_driver_range() {
        let error =
            validate_requests(&[CustomModeRequest::with_refresh_rate(1440, 1080, 0)]).unwrap_err();

        assert!(error.to_string().contains("1..=1000"));
    }

    #[test]
    fn existing_windows_mode_matches_creation_request() {
        let mode = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        };

        assert!(available_mode_matches_request(
            &mode,
            ResolvedCustomModeRequest {
                width: 1440,
                height: 1080,
                refresh_hz: 240,
            },
            32,
        ));
        assert!(!available_mode_matches_request(
            &mode,
            ResolvedCustomModeRequest {
                width: 1440,
                height: 1080,
                refresh_hz: 239,
            },
            32,
        ));
        assert!(!available_mode_matches_request(
            &mode,
            ResolvedCustomModeRequest {
                width: 1440,
                height: 1080,
                refresh_hz: 240,
            },
            16,
        ));
    }

    #[test]
    fn existing_windows_mode_is_reused_without_custom_creation() {
        let requests = [ResolvedCustomModeRequest {
            width: 1440,
            height: 1080,
            refresh_hz: 240,
        }];
        let available = [AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        }];

        let (missing, reused) = partition_creation_requests(&requests, &available, 32);

        assert!(missing.is_empty());
        assert_eq!(reused, available);
    }

    #[test]
    fn first_registration_of_existing_windows_mode_counts_as_reused() {
        let mode = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let target = test_registry_target();
        let mut registry = CustomModeRegistry::default();

        let results = register_reused_modes(&mut registry, &target, &[mode]);

        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].outcome,
            CreateModeOutcome::ExistingModeRegistered
        );
        assert_eq!(results[0].mode.display_label(), "1440×1080 · 240 Hz");
        assert_eq!(registry, registry_with_existing_mode(mode));
    }

    #[test]
    fn repeated_registration_of_existing_windows_mode_counts_as_already_added() {
        let mode = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let target = test_registry_target();
        let mut registry = registry_with_existing_mode(mode);
        let original = registry.clone();

        let results = register_reused_modes(&mut registry, &target, &[mode]);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].outcome, CreateModeOutcome::AlreadyRegistered);
        assert_eq!(results[0].mode.display_label(), "1440×1080 · 240 Hz");
        assert_eq!(registry, original);
    }

    #[test]
    fn reused_mode_registration_reports_new_and_duplicate_entries_separately() {
        let existing = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let new = AvailableDisplayMode {
            width: 1280,
            height: 960,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let target = test_registry_target();
        let mut registry = registry_with_existing_mode(existing);

        let results = register_reused_modes(&mut registry, &target, &[existing, new]);

        assert_eq!(
            results
                .iter()
                .map(|result| result.outcome)
                .collect::<Vec<_>>(),
            vec![
                CreateModeOutcome::AlreadyRegistered,
                CreateModeOutcome::ExistingModeRegistered,
            ]
        );
        assert_eq!(registry.entries.len(), 2);
        validate_registry(&registry).unwrap();
    }

    #[test]
    fn windows_modes_are_hidden_until_user_adds_them() {
        let available = [AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        }];
        let mut descriptors = Vec::new();
        let registry = CustomModeRegistry::default();
        let target = test_registry_target();

        append_registered_existing_modes(
            &mut descriptors,
            &registry,
            &target,
            &available,
            GpuVendor::Nvidia,
        )
        .unwrap();

        assert!(descriptors.is_empty());
    }

    #[test]
    fn user_added_windows_mode_is_listed_as_registered_existing() {
        let available = [AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        }];
        let registry = registry_with_existing_mode(available[0]);
        let target = test_registry_target();
        let mut descriptors = Vec::new();

        append_registered_existing_modes(
            &mut descriptors,
            &registry,
            &target,
            &available,
            GpuVendor::Nvidia,
        )
        .unwrap();

        assert_eq!(descriptors.len(), 1);
        assert_eq!((descriptors[0].width, descriptors[0].height), (1440, 1080));
        assert_eq!(descriptors[0].bits_per_pixel, 32);
        assert!(!descriptors[0].owned_by_valstretch);
        assert!(descriptors[0].registered_existing);
        assert!(descriptors[0].id.starts_with("existing-"));
    }

    #[test]
    fn disabling_monitor_does_not_hide_registered_existing_mode() {
        let mode = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let registry = registry_with_existing_mode(mode);
        let mut disabled_target = test_registry_target();
        disabled_target.monitor_device_path.clear();
        let mut descriptors = Vec::new();

        append_registered_existing_modes(
            &mut descriptors,
            &registry,
            &disabled_target,
            &[mode],
            GpuVendor::Nvidia,
        )
        .unwrap();

        assert_eq!(descriptors.len(), 1);
        assert_eq!((descriptors[0].width, descriptors[0].height), (1440, 1080));
    }

    const PHYSICAL_MONITOR_PATH: &str =
        r"\\?\DISPLAY#MSI4CD8#5&3829aa44&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    fn renumbered_registry_target(gdi_device_name: &str) -> RegistryTarget {
        RegistryTarget {
            vendor: GpuVendor::Nvidia,
            gdi_device_name: gdi_device_name.to_string(),
            monitor_device_path: PHYSICAL_MONITOR_PATH.to_string(),
        }
    }

    fn recovery_mode(width: u32, height: u32, gdi_device_name: &str) -> ResolvedDriverMode {
        let display_mode = AvailableDisplayMode {
            width,
            height,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let identity = ModeIdentity::Existing(display_mode.into());
        ResolvedDriverMode {
            mode_id: stable_mode_id(&identity),
            vendor: GpuVendor::Nvidia,
            gdi_device_name: gdi_device_name.to_string(),
            display_mode,
            refresh_numerator: 240,
            refresh_denominator: 1,
        }
    }

    fn register_recovery_mode(
        registry: &mut CustomModeRegistry,
        mode: &ResolvedDriverMode,
        monitor_device_path: &str,
    ) {
        let identity = ModeIdentity::Existing(mode.display_mode.into());
        registry.entries.push(RegistryEntry {
            target: RegistryTarget {
                vendor: mode.vendor,
                gdi_device_name: mode.gdi_device_name.clone(),
                monitor_device_path: monitor_device_path.to_string(),
            },
            identity,
            nvidia_backend: None,
        });
    }

    fn recovery_probe(gdi_device_name: &str, monitor_device_path: &str) -> DisplayTargetProbe {
        DisplayTargetProbe {
            gdi_device_name: gdi_device_name.to_string(),
            adapter_device_path: "adapter-path".to_string(),
            monitor_friendly_name: "Recovery monitor".to_string(),
            monitor_device_path: monitor_device_path.to_string(),
            adapter_luid_high: 1,
            adapter_luid_low: 2,
            source_id: 3,
            target_id: 4,
            is_primary: false,
            target_available: true,
            path_flags: 0,
            width: 1920,
            height: 1080,
            bits_per_pixel: 32,
            refresh_rate: RationalRefreshRate {
                numerator: 240,
                denominator: 1,
            },
            output_technology: 0,
            rotation: 0,
            scaling: 0,
            adapter: ProbeMapping::Failed("unused in recovery identity test".to_string()),
            monitor: ProbeMapping::Failed("unused in recovery identity test".to_string()),
            nvidia_display_id: ProbeMapping::Failed("unused in recovery identity test".to_string()),
        }
    }

    #[test]
    fn pending_monitor_recovery_resolves_reused_windows_guide_listed_with_nvidia_id() {
        let old_gdi = r"\\.\DISPLAY29";
        let windows_guide = AvailableDisplayMode {
            width: MONITOR_AUTO_GUIDE_WIDTH,
            height: MONITOR_AUTO_GUIDE_HEIGHT,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let mut registry = CustomModeRegistry::default();
        let registry_target = renumbered_registry_target(old_gdi);
        // Reusing a published driver mode registers its Windows identity, while the catalog
        // keeps the NVIDIA descriptor and suppresses the duplicate existing-* descriptor.
        register_reused_modes(&mut registry, &registry_target, &[windows_guide]);
        let mut descriptors = vec![CustomModeDescriptor {
            id: "nvidia-external-guide".to_string(),
            vendor: GpuVendor::Nvidia,
            width: windows_guide.width,
            height: windows_guide.height,
            bits_per_pixel: windows_guide.bits_per_pixel,
            refresh_numerator: 239_992,
            refresh_denominator: 1000,
            refresh_label: "240 Hz".to_string(),
            owned_by_valstretch: false,
            registered_existing: false,
        }];
        append_registered_existing_modes(
            &mut descriptors,
            &registry,
            &registry_target,
            &[windows_guide],
            GpuVendor::Nvidia,
        )
        .unwrap();
        assert_eq!(descriptors.len(), 1);
        let mut display_target = test_driver_target(
            2560,
            1440,
            RationalRefreshRate {
                numerator: 240,
                denominator: 1,
            },
        );
        display_target.gdi_device_name = old_gdi.to_string();
        let catalog = DriverModeCatalog {
            target: display_target,
            modes: descriptors,
        };
        let (guide, _) = resolve_catalog_mode(&catalog, "nvidia-external-guide").unwrap();
        let target = recovery_mode(1440, 1080, old_gdi);
        assert_ne!(stable_mode_id(&registry.entries[0].identity), guide.mode_id);

        // Persisted data retains the same schema and must support repeated GDI renumbering.
        let encoded = serde_json::to_vec(&registry).unwrap();
        let registry: CustomModeRegistry = serde_json::from_slice(&encoded).unwrap();
        for current_gdi in [r"\\.\DISPLAY1", r"\\.\DISPLAY3"] {
            assert_eq!(
                resolve_monitor_auto_recovery_gdi_device_from(
                    &registry,
                    &guide,
                    &target,
                    &[recovery_probe(current_gdi, PHYSICAL_MONITOR_PATH)],
                )
                .unwrap(),
                current_gdi
            );
        }
    }

    #[test]
    fn pending_monitor_recovery_requires_exact_reused_windows_identity() {
        let mut guide = recovery_mode(
            MONITOR_AUTO_GUIDE_WIDTH,
            MONITOR_AUTO_GUIDE_HEIGHT,
            r"\\.\DISPLAY29",
        );
        guide.mode_id = "nvidia-external-guide".to_string();
        let target = recovery_mode(1440, 1080, &guide.gdi_device_name);
        for field in ["width", "height", "depth", "frequency", "vendor"] {
            let mut different = guide.clone();
            match field {
                "width" => different.display_mode.width += 1,
                "height" => different.display_mode.height += 1,
                "depth" => different.display_mode.bits_per_pixel = 16,
                "frequency" => different.display_mode.display_frequency = 144,
                "vendor" => different.vendor = GpuVendor::Amd,
                _ => unreachable!(),
            }
            let mut registry = CustomModeRegistry::default();
            register_recovery_mode(&mut registry, &different, PHYSICAL_MONITOR_PATH);
            let error = resolve_monitor_auto_recovery_gdi_device_from(
                &registry,
                &guide,
                &target,
                &[recovery_probe(r"\\.\DISPLAY1", PHYSICAL_MONITOR_PATH)],
            )
            .unwrap_err();
            assert!(error.to_string().contains("没有已登记"), "{field}: {error}");
        }
    }

    #[test]
    fn pending_monitor_recovery_rejects_conflicting_reused_windows_display_paths() {
        let mut guide = recovery_mode(
            MONITOR_AUTO_GUIDE_WIDTH,
            MONITOR_AUTO_GUIDE_HEIGHT,
            r"\\.\DISPLAY29",
        );
        let mut target = recovery_mode(1440, 1080, &guide.gdi_device_name);
        guide.mode_id = "nvidia-external-guide".to_string();
        target.mode_id = "nvidia-external-target".to_string();
        let mut registry = CustomModeRegistry::default();
        register_recovery_mode(&mut registry, &guide, PHYSICAL_MONITOR_PATH);
        register_recovery_mode(&mut registry, &target, "different-physical-monitor");

        let error = resolve_monitor_auto_recovery_gdi_device_from(
            &registry,
            &guide,
            &target,
            &[recovery_probe(r"\\.\DISPLAY1", PHYSICAL_MONITOR_PATH)],
        )
        .unwrap_err();
        assert!(error.to_string().contains("没有共同的物理显示器登记"));
    }

    #[test]
    fn pending_monitor_recovery_reports_missing_persisted_identity_without_reboot_claim() {
        let mut guide = recovery_mode(
            MONITOR_AUTO_GUIDE_WIDTH,
            MONITOR_AUTO_GUIDE_HEIGHT,
            r"\\.\DISPLAY29",
        );
        guide.mode_id = "nvidia-external-guide".to_string();
        let target = recovery_mode(1440, 1080, &guide.gdi_device_name);
        for missing_path in [false, true] {
            let mut registry = CustomModeRegistry::default();
            if missing_path {
                register_recovery_mode(&mut registry, &guide, "");
            }
            let error = resolve_monitor_auto_recovery_gdi_device_from(
                &registry,
                &guide,
                &target,
                &[recovery_probe(r"\\.\DISPLAY1", PHYSICAL_MONITOR_PATH)],
            )
            .unwrap_err();
            let message = format!("{error:#}");
            assert!(message.contains("重启 Windows 无法补齐这份登记"));
            assert!(message.contains("custom-mode-registry.json"));
            assert!(message.contains("联系开发者"));
            assert!(message.contains("请勿删除恢复记录"));
        }
    }

    #[test]
    fn pending_monitor_recovery_resolves_renumbered_gdi_name_by_physical_monitor() {
        let old_gdi = r"\\.\DISPLAY2";
        let new_gdi = r"\\.\DISPLAY1";
        let guide = recovery_mode(MONITOR_AUTO_GUIDE_WIDTH, MONITOR_AUTO_GUIDE_HEIGHT, old_gdi);
        let target = recovery_mode(1440, 1080, old_gdi);
        let mut registry = CustomModeRegistry::default();
        register_recovery_mode(&mut registry, &guide, PHYSICAL_MONITOR_PATH);
        register_recovery_mode(&mut registry, &target, PHYSICAL_MONITOR_PATH);
        let active_targets = [
            recovery_probe(new_gdi, PHYSICAL_MONITOR_PATH),
            recovery_probe(
                old_gdi,
                r"\\?\DISPLAY#ACR4CD8#5&3829aa44&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
            ),
        ];

        let resolved = resolve_monitor_auto_recovery_gdi_device_from(
            &registry,
            &guide,
            &target,
            &active_targets,
        )
        .unwrap();

        assert_eq!(resolved, new_gdi);
    }

    #[test]
    fn pending_monitor_recovery_ignores_pathless_old_registration_after_driver_reinstall() {
        let old_gdi = r"\\.\DISPLAY1";
        let current_gdi = r"\\.\DISPLAY18";
        let current_path =
            r"\\?\DISPLAY#SKG2402#5&18560b1f&5&UID4356#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let guide = recovery_mode(
            MONITOR_AUTO_GUIDE_WIDTH,
            MONITOR_AUTO_GUIDE_HEIGHT,
            current_gdi,
        );
        let target = recovery_mode(1440, 1080, current_gdi);
        let mut registry = CustomModeRegistry::default();
        register_recovery_mode(&mut registry, &guide, current_path);
        register_recovery_mode(&mut registry, &target, "");
        registry.entries[1].target.gdi_device_name = old_gdi.to_string();
        register_recovery_mode(&mut registry, &target, current_path);

        let resolved = resolve_monitor_auto_recovery_gdi_device_from(
            &registry,
            &guide,
            &target,
            &[recovery_probe(current_gdi, current_path)],
        )
        .unwrap();

        assert_eq!(resolved, current_gdi);
    }

    #[test]
    fn pending_monitor_recovery_rejects_target_with_only_pathless_registration() {
        let current_gdi = r"\\.\DISPLAY18";
        let guide = recovery_mode(
            MONITOR_AUTO_GUIDE_WIDTH,
            MONITOR_AUTO_GUIDE_HEIGHT,
            current_gdi,
        );
        let target = recovery_mode(1440, 1080, current_gdi);
        let mut registry = CustomModeRegistry::default();
        register_recovery_mode(&mut registry, &guide, PHYSICAL_MONITOR_PATH);
        register_recovery_mode(&mut registry, &target, "");

        let error = resolve_monitor_auto_recovery_gdi_device_from(
            &registry,
            &guide,
            &target,
            &[recovery_probe(current_gdi, PHYSICAL_MONITOR_PATH)],
        )
        .unwrap_err();

        assert!(format!("{error:#}").contains("缺少 Monitor 设备接口路径"));
    }

    #[test]
    fn pending_monitor_recovery_uses_unique_guide_mode_identity_when_target_is_unregistered() {
        let old_gdi = r"\\.\DISPLAY2";
        let new_gdi = r"\\.\DISPLAY1";
        let guide = recovery_mode(MONITOR_AUTO_GUIDE_WIDTH, MONITOR_AUTO_GUIDE_HEIGHT, old_gdi);
        let target = recovery_mode(1440, 1080, old_gdi);
        let mut registry = CustomModeRegistry::default();
        register_recovery_mode(&mut registry, &guide, PHYSICAL_MONITOR_PATH);

        let resolved = resolve_monitor_auto_recovery_gdi_device_from(
            &registry,
            &guide,
            &target,
            &[recovery_probe(new_gdi, PHYSICAL_MONITOR_PATH)],
        )
        .unwrap();

        assert_eq!(resolved, new_gdi);
    }

    #[test]
    fn pending_monitor_recovery_rejects_ambiguous_physical_monitor_mapping() {
        let old_gdi = r"\\.\DISPLAY2";
        let guide = recovery_mode(MONITOR_AUTO_GUIDE_WIDTH, MONITOR_AUTO_GUIDE_HEIGHT, old_gdi);
        let target = recovery_mode(1440, 1080, old_gdi);
        let mut registry = CustomModeRegistry::default();
        let other_path =
            r"\\?\DISPLAY#ACR4CD8#5&3829aa44&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        register_recovery_mode(&mut registry, &guide, PHYSICAL_MONITOR_PATH);
        register_recovery_mode(&mut registry, &guide, other_path);
        register_recovery_mode(&mut registry, &target, PHYSICAL_MONITOR_PATH);
        register_recovery_mode(&mut registry, &target, other_path);

        let error = resolve_monitor_auto_recovery_gdi_device_from(
            &registry,
            &guide,
            &target,
            &[
                recovery_probe(r"\\.\DISPLAY1", PHYSICAL_MONITOR_PATH),
                recovery_probe(r"\\.\DISPLAY2", other_path),
            ],
        )
        .unwrap_err();

        assert!(error.to_string().contains("多个活动显示路径"));
    }

    #[test]
    fn pending_monitor_recovery_does_not_use_reused_gdi_name_for_another_monitor() {
        let old_gdi = r"\\.\DISPLAY2";
        let guide = recovery_mode(MONITOR_AUTO_GUIDE_WIDTH, MONITOR_AUTO_GUIDE_HEIGHT, old_gdi);
        let target = recovery_mode(1440, 1080, old_gdi);
        let mut registry = CustomModeRegistry::default();
        register_recovery_mode(&mut registry, &guide, PHYSICAL_MONITOR_PATH);
        register_recovery_mode(&mut registry, &target, PHYSICAL_MONITOR_PATH);

        let error = resolve_monitor_auto_recovery_gdi_device_from(
            &registry,
            &guide,
            &target,
            &[recovery_probe(
                old_gdi,
                r"\\?\DISPLAY#ACR4CD8#5&3829aa44&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
            )],
        )
        .unwrap_err();

        assert!(format!("{error:#}").contains("找不到自动事务登记的物理显示器"));
    }

    #[test]
    fn gdi_renumbering_after_monitor_cycle_keeps_ownership() {
        // Monitor 自动路线每局游戏禁用再启用显示器后，Windows 会重新分配 GDI 编号
        // （实测 DISPLAY29 -> DISPLAY1）；物理设备接口路径保持不变。
        let registered = renumbered_registry_target(r"\\.\DISPLAY29");
        let current = renumbered_registry_target(r"\\.\DISPLAY1");

        assert!(registered.same_display_source(&current));
        assert!(current.same_display_source(&registered));
    }

    #[test]
    fn different_physical_monitors_never_share_ownership_despite_gdi_reuse() {
        let mut other_monitor = renumbered_registry_target(r"\\.\DISPLAY1");
        other_monitor.monitor_device_path =
            r"\\?\DISPLAY#ACR4CD8#5&3829aa44&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                .to_string();

        assert!(!renumbered_registry_target(r"\\.\DISPLAY1").same_display_source(&other_monitor));
    }

    #[test]
    fn missing_monitor_path_falls_back_to_gdi_name() {
        let mut without_path = test_registry_target();
        without_path.monitor_device_path.clear();
        let mut other_gdi = without_path.clone();
        other_gdi.gdi_device_name = r"\\.\DISPLAY2".to_string();

        assert!(without_path.same_display_source(&test_registry_target()));
        assert!(!without_path.same_display_source(&other_gdi));
    }

    #[test]
    fn registered_existing_mode_survives_monitor_renumbering_restart() {
        let mode = AvailableDisplayMode {
            width: 1920,
            height: 1440,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let registry = CustomModeRegistry {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: vec![RegistryEntry {
                target: renumbered_registry_target(r"\\.\DISPLAY29"),
                identity: ModeIdentity::Existing(mode.into()),
                nvidia_backend: None,
            }],
        };
        let current_target = renumbered_registry_target(r"\\.\DISPLAY1");
        let mut descriptors = Vec::new();

        append_registered_existing_modes(
            &mut descriptors,
            &registry,
            &current_target,
            &[mode],
            GpuVendor::Nvidia,
        )
        .unwrap();

        assert_eq!(descriptors.len(), 1);
        assert_eq!((descriptors[0].width, descriptors[0].height), (1920, 1440));
        assert!(descriptors[0].id.starts_with("existing-"));
    }

    #[test]
    fn auto_mode_resolution_uses_stable_id_and_exact_refresh() {
        let catalog = DriverModeCatalog {
            target: test_driver_target(
                1920,
                1080,
                RationalRefreshRate {
                    numerator: 240,
                    denominator: 1,
                },
            ),
            modes: vec![
                CustomModeDescriptor {
                    id: "existing-low".to_string(),
                    vendor: GpuVendor::Nvidia,
                    width: 1440,
                    height: 1080,
                    bits_per_pixel: 32,
                    refresh_numerator: 144,
                    refresh_denominator: 1,
                    refresh_label: "144 Hz".to_string(),
                    owned_by_valstretch: true,
                    registered_existing: true,
                },
                CustomModeDescriptor {
                    id: "existing-high".to_string(),
                    vendor: GpuVendor::Nvidia,
                    width: 1440,
                    height: 1080,
                    bits_per_pixel: 32,
                    refresh_numerator: 240,
                    refresh_denominator: 1,
                    refresh_label: "240 Hz".to_string(),
                    owned_by_valstretch: true,
                    registered_existing: true,
                },
            ],
        };

        let (resolved, requires_publication) =
            resolve_catalog_mode(&catalog, "existing-high").unwrap();
        assert!(!requires_publication);
        assert_eq!(resolved.mode_id, "existing-high");
        assert_eq!(resolved.display_mode.width, 1440);
        assert_eq!(resolved.display_mode.display_frequency, 240);
        assert!(resolve_catalog_mode(&catalog, "missing").is_err());
    }

    #[test]
    fn auto_mode_resolution_rejects_duplicate_stable_ids() {
        let descriptor = CustomModeDescriptor {
            id: "duplicate".to_string(),
            vendor: GpuVendor::Nvidia,
            width: 1280,
            height: 882,
            bits_per_pixel: 32,
            refresh_numerator: 240,
            refresh_denominator: 1,
            refresh_label: "240 Hz".to_string(),
            owned_by_valstretch: true,
            registered_existing: true,
        };
        let catalog = DriverModeCatalog {
            target: test_driver_target(
                1920,
                1080,
                RationalRefreshRate {
                    numerator: 240,
                    denominator: 1,
                },
            ),
            modes: vec![descriptor.clone(), descriptor],
        };

        assert!(resolve_catalog_mode(&catalog, "duplicate")
            .unwrap_err()
            .to_string()
            .contains("实际为 2"));
    }

    #[test]
    fn enabling_monitor_does_not_duplicate_mode_registered_while_disabled() {
        let mode = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let mut disabled_target = test_registry_target();
        disabled_target.monitor_device_path.clear();
        let mut registry = CustomModeRegistry {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: vec![RegistryEntry {
                target: disabled_target,
                identity: ModeIdentity::Existing(mode.into()),
                nvidia_backend: None,
            }],
        };

        let results = register_reused_modes(&mut registry, &test_registry_target(), &[mode]);

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].outcome, CreateModeOutcome::AlreadyRegistered);
        assert_eq!(registry.entries.len(), 1);
    }

    #[test]
    fn registered_existing_mode_does_not_require_custom_catalog_publication() {
        let mut descriptor = CustomModeDescriptor {
            id: "existing-test".to_string(),
            vendor: GpuVendor::Nvidia,
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            refresh_numerator: 240,
            refresh_denominator: 1,
            refresh_label: "240 Hz".to_string(),
            owned_by_valstretch: false,
            registered_existing: true,
        };

        assert!(!descriptor.requires_custom_mode_publication());

        descriptor.registered_existing = false;
        assert!(descriptor.requires_custom_mode_publication());
    }

    #[test]
    fn active_mode_cannot_be_deleted() {
        let target = test_driver_target(
            1440,
            1080,
            RationalRefreshRate {
                numerator: 239_992,
                denominator: 1_000,
            },
        );
        let mode = CustomModeDescriptor {
            id: "existing-active".to_string(),
            vendor: GpuVendor::Nvidia,
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            refresh_numerator: 240,
            refresh_denominator: 1,
            refresh_label: "240 Hz".to_string(),
            owned_by_valstretch: false,
            registered_existing: true,
        };
        assert!(mode.is_active_on(&target));
        let catalog = DriverModeCatalog {
            target,
            modes: vec![mode],
        };

        assert!(ensure_catalog_mode_deletable(&catalog, "existing-active")
            .unwrap_err()
            .to_string()
            .contains("正在使用"));

        let mut inactive_catalog = catalog;
        inactive_catalog.target.current_width = 2560;
        inactive_catalog.target.current_height = 1440;
        assert!(ensure_catalog_mode_deletable(&inactive_catalog, "existing-active").is_ok());
    }

    #[test]
    fn registered_existing_mode_is_removed_only_for_current_target() {
        let mode = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        };
        let target = test_registry_target();
        let other_target = RegistryTarget {
            gdi_device_name: r"\\.\DISPLAY2".to_string(),
            monitor_device_path: "other-monitor-path".to_string(),
            ..target.clone()
        };
        let identity = ModeIdentity::Existing(mode.into());
        let mut registry = CustomModeRegistry {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: vec![
                RegistryEntry {
                    target: target.clone(),
                    identity: identity.clone(),
                    nvidia_backend: None,
                },
                RegistryEntry {
                    target: other_target.clone(),
                    identity: identity.clone(),
                    nvidia_backend: None,
                },
            ],
        };

        unregister_existing_mode(&mut registry, &target, &stable_mode_id(&identity)).unwrap();

        assert_eq!(
            registry.entries,
            vec![RegistryEntry {
                target: other_target,
                identity,
                nvidia_backend: None,
            }]
        );
    }

    #[test]
    fn custom_mode_takes_precedence_over_same_windows_mode() {
        let mut descriptors = vec![CustomModeDescriptor {
            id: "nvidia-custom".to_string(),
            vendor: GpuVendor::Nvidia,
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            refresh_numerator: 239_992,
            refresh_denominator: 1000,
            refresh_label: "240 Hz".to_string(),
            owned_by_valstretch: true,
            registered_existing: false,
        }];
        let available = [AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        }];
        let registry = registry_with_existing_mode(available[0]);
        let target = test_registry_target();

        append_registered_existing_modes(
            &mut descriptors,
            &registry,
            &target,
            &available,
            GpuVendor::Nvidia,
        )
        .unwrap();

        assert_eq!(descriptors.len(), 1);
        assert!(!descriptors[0].registered_existing);
    }

    #[test]
    fn registry_rejects_unknown_schema() {
        let registry = CustomModeRegistry {
            schema_version: 99,
            entries: Vec::new(),
        };
        assert!(validate_registry(&registry)
            .unwrap_err()
            .to_string()
            .contains("schema"));
    }

    #[test]
    fn legacy_nvidia_entries_use_non_destructive_publish_and_exact_catalog_delete() {
        assert_eq!(
            resolve_nvidia_publication_backend(None),
            CustomModeBackend::NvApi
        );
        assert_eq!(
            resolve_nvidia_deletion_backend(None),
            (CustomModeBackend::NvApi, true)
        );
        assert_eq!(
            resolve_nvidia_deletion_backend(Some(CustomModeBackend::Ct)),
            (CustomModeBackend::Ct, false)
        );
    }

    #[test]
    fn registry_round_trip_is_strict() {
        let path = std::env::temp_dir().join(format!(
            "valstretch-mode-registry-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let registry = registry_with_existing_mode(AvailableDisplayMode {
            width: 1440,
            height: 1080,
            bits_per_pixel: 32,
            display_frequency: 240,
        });
        save_registry_to_path(&path, &registry).unwrap();
        assert_eq!(load_registry_from_path(&path).unwrap(), registry);
        fs::remove_file(path).unwrap();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "reads the installed NVIDIA/AMD driver and current primary display"]
    fn primary_driver_service_read_only_probe() {
        let catalog = enumerate_primary_modes().expect("enumerate primary driver custom modes");
        eprintln!("catalog={catalog:#?}");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "compares the installed driver custom catalog with Windows display modes"]
    fn primary_1980_mode_publication_read_only_probe() {
        let mut session = open_primary_session().expect("open primary driver session");
        let custom_modes = session
            .enumerate_modes()
            .expect("enumerate driver custom modes");
        let windows_modes = display::enumerate_display_modes(&session.target.gdi_device_name)
            .expect("enumerate Windows display modes");

        let relevant_custom = custom_modes
            .iter()
            .filter(|mode| {
                let (width, height) = mode.dimensions();
                height == 1440 && (width == 1980 || width == 1984)
            })
            .collect::<Vec<_>>();
        let relevant_windows = windows_modes
            .iter()
            .filter(|mode| mode.height == 1440 && (mode.width == 1980 || mode.width == 1984))
            .collect::<Vec<_>>();

        eprintln!("target={:#?}", session.target);
        eprintln!("custom={relevant_custom:#?}");
        eprintln!("windows={relevant_windows:#?}");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "tests the installed driver acceptance of the primary 1440x1080 mode"]
    fn primary_existing_1440_mode_read_only_probe() {
        let session = open_primary_session().expect("open primary driver session");
        let frequency = round_refresh_rate(session.target.refresh_rate).expect("round refresh");
        let request = ResolvedCustomModeRequest {
            width: 1440,
            height: 1080,
            refresh_hz: frequency,
        };
        let available = display::enumerate_display_modes(&session.target.gdi_device_name)
            .expect("enumerate Windows display modes");
        let mode = available
            .into_iter()
            .find(|mode| available_mode_matches_request(mode, request, session.bits_per_pixel))
            .expect("1440x1080 mode at the current refresh must already exist");

        display::validate_display_mode_for_device(&session.target.gdi_device_name, mode)
            .expect("driver must accept the exact existing mode");
        eprintln!("validated existing mode: {mode:?}");
    }
}
