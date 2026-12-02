//! 驱动自定义模式公开类型、内部身份模型与主显示器会话封装。

use crate::custom_resolution::{
    self, CustomModeBackend, CustomModeFingerprint, CustomResolutionSpec, PreparedCustomMode,
};
use crate::display::{self, AvailableDisplayMode};
use crate::display_target::RationalRefreshRate;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[cfg(windows)]
use crate::amd_adl::{AmdAdl, AmdCustomMode, AmdDisplayTarget, AmdModeIdentity};

pub(super) const REGISTRY_SCHEMA_VERSION: u32 = 1;
pub(super) const MODE_ORDER_SCHEMA_VERSION: u32 = 1;
const ACTIVE_MODE_REFRESH_TOLERANCE_HZ: f64 = 0.05;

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
    pub(super) monitor_device_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CustomModeRequest {
    pub width: u32,
    pub height: u32,
    pub(super) refresh_hz: Option<u32>,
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
pub(super) struct ResolvedCustomModeRequest {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) refresh_hz: u32,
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

/// 自动模式精确应用所需的稳定模式身份和 Windows 显示模式。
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

    pub(super) fn from_backend_mode(mode: &BackendMode) -> Self {
        let (width, height) = mode.dimensions();
        Self::new(width, height, format_refresh_rate(mode.refresh_rate()))
    }

    pub(super) fn from_available_mode(mode: AvailableDisplayMode) -> Self {
        Self::new(
            mode.width,
            mode.height,
            format!("{} Hz", mode.display_frequency),
        )
    }

    pub(super) fn from_descriptor(mode: &CustomModeDescriptor) -> Self {
        Self::new(mode.width, mode.height, mode.refresh_label.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteModeOutcome {
    DriverCustomModeDeleted,
    /// 旧版 ValStretch 登记但未记录 backend 的 NVIDIA 模式已从 NVAPI catalog 删除；CT cache 状态未知。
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
pub(super) struct ExistingModeIdentity {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) bits_per_pixel: u32,
    pub(super) display_frequency: u32,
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
pub(super) enum ModeIdentity {
    Nvidia(CustomModeFingerprint),
    #[cfg(windows)]
    Amd(AmdModeIdentity),
    Existing(ExistingModeIdentity),
}

#[derive(Debug)]
pub(super) enum BackendMode {
    Nvidia {
        fingerprint: CustomModeFingerprint,
        backend: Option<CustomModeBackend>,
    },
    #[cfg(windows)]
    Amd(AmdCustomMode),
}

impl BackendMode {
    pub(super) fn identity(&self) -> ModeIdentity {
        match self {
            Self::Nvidia { fingerprint, .. } => ModeIdentity::Nvidia(fingerprint.clone()),
            #[cfg(windows)]
            Self::Amd(mode) => ModeIdentity::Amd(mode.identity()),
        }
    }

    pub(super) fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Nvidia { fingerprint, .. } => (fingerprint.width, fingerprint.height),
            #[cfg(windows)]
            Self::Amd(mode) => (mode.width, mode.height),
        }
    }

    pub(super) fn refresh_rate(&self) -> RationalRefreshRate {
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

    pub(super) fn nvidia_backend(&self) -> Option<CustomModeBackend> {
        match self {
            Self::Nvidia { backend, .. } => *backend,
            #[cfg(windows)]
            Self::Amd(_) => None,
        }
    }
}

pub(super) enum PreparedMode {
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

pub(super) enum BackendSession {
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

pub(super) struct PrimarySession {
    pub(super) target: DriverDisplayTarget,
    pub(super) backend: BackendSession,
    pub(super) bits_per_pixel: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RegistryTarget {
    pub(super) vendor: GpuVendor,
    pub(super) gdi_device_name: String,
    /// 物理显示器设备接口路径；非空时作为跨会话稳定归属键。
    /// Monitor 禁用期间 Windows 会清空该字段，此时退回 GDI 名称匹配。
    pub(super) monitor_device_path: String,
}

impl RegistryTarget {
    /// 判断两条登记是否指向同一物理显示源。
    ///
    /// Monitor 禁用再启用后 Windows 会重编号 `\\.\DISPLAYn`，因此双方都有物理接口路径时
    /// 按路径匹配；任一侧缺失（禁用期间）时再按 GDI 名称匹配。
    pub(super) fn same_display_source(&self, other: &Self) -> bool {
        self.vendor == other.vendor
            && match (self.physical_monitor_key(), other.physical_monitor_key()) {
                (Some(this), Some(that)) => this.eq_ignore_ascii_case(that),
                _ => self
                    .gdi_device_name
                    .eq_ignore_ascii_case(&other.gdi_device_name),
            }
    }

    pub(super) fn physical_monitor_key(&self) -> Option<&str> {
        let path = self.monitor_device_path.trim();
        (!path.is_empty()).then_some(path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RegistryEntry {
    pub(super) target: RegistryTarget,
    pub(super) identity: ModeIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) nvidia_backend: Option<CustomModeBackend>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CustomModeRegistry {
    pub(super) schema_version: u32,
    pub(super) entries: Vec<RegistryEntry>,
}

impl Default for CustomModeRegistry {
    fn default() -> Self {
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

pub(super) struct CreatedBackendMode {
    pub(super) mode: BackendMode,
    pub(super) windows_published: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DriverModeOrder {
    pub(super) schema_version: u32,
    pub(super) mode_ids: Vec<String>,
}

impl Default for DriverModeOrder {
    fn default() -> Self {
        Self {
            schema_version: MODE_ORDER_SCHEMA_VERSION,
            mode_ids: Vec::new(),
        }
    }
}

impl PrimarySession {
    pub(super) fn registry_target(&self) -> RegistryTarget {
        RegistryTarget {
            vendor: self.target.vendor,
            gdi_device_name: self.target.gdi_device_name.clone(),
            monitor_device_path: self.target.monitor_device_path.clone(),
        }
    }

    pub(super) fn enumerate_modes(&mut self) -> Result<Vec<BackendMode>> {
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

    pub(super) fn prepare_modes(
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

    pub(super) fn create_prepared(&mut self, prepared: PreparedMode) -> Result<CreatedBackendMode> {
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

    pub(super) fn delete_mode(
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

    pub(super) fn rollback_modes(&mut self, modes: &[CreatedBackendMode]) -> Result<()> {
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

pub(super) fn round_refresh_rate(refresh: RationalRefreshRate) -> Result<u32> {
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

pub(super) fn format_refresh_rate(refresh: RationalRefreshRate) -> String {
    match round_refresh_rate(refresh) {
        Ok(refresh_hz) => format!("{refresh_hz} Hz"),
        Err(_) => "invalid".to_string(),
    }
}

pub(super) fn stable_mode_id(identity: &ModeIdentity) -> String {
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
