//! 当前主显示器的 NVIDIA/AMD 自定义模式管理。

use crate::custom_resolution::{self, CustomModeFingerprint, CustomResolutionSpec};
use crate::display_target::{self, DisplayTargetProbe, ProbeMapping, RationalRefreshRate};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::amd_adl::{AmdAdl, AmdCustomMode, AmdDisplayTarget, AmdModeIdentity};

const REGISTRY_SCHEMA_VERSION: u32 = 1;
const REGISTRY_FILE_NAME: &str = "custom-mode-registry.json";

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
}

impl CustomModeRequest {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomModeDescriptor {
    pub id: String,
    pub vendor: GpuVendor,
    pub width: u32,
    pub height: u32,
    pub refresh_numerator: u32,
    pub refresh_denominator: u32,
    pub refresh_label: String,
    pub owned_by_valstretch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverModeCatalog {
    pub target: DriverDisplayTarget,
    pub modes: Vec<CustomModeDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "vendor", content = "mode", rename_all = "snake_case")]
enum ModeIdentity {
    Nvidia(CustomModeFingerprint),
    #[cfg(windows)]
    Amd(AmdModeIdentity),
}

#[derive(Debug)]
enum BackendMode {
    Nvidia(CustomModeFingerprint),
    #[cfg(windows)]
    Amd(AmdCustomMode),
}

impl BackendMode {
    fn identity(&self) -> ModeIdentity {
        match self {
            Self::Nvidia(mode) => ModeIdentity::Nvidia(mode.clone()),
            #[cfg(windows)]
            Self::Amd(mode) => ModeIdentity::Amd(mode.identity()),
        }
    }

    fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Nvidia(mode) => (mode.width, mode.height),
            #[cfg(windows)]
            Self::Amd(mode) => (mode.width, mode.height),
        }
    }

    fn refresh_rate(&self) -> RationalRefreshRate {
        match self {
            Self::Nvidia(mode) => RationalRefreshRate {
                numerator: mode.physical_refresh_millihz,
                denominator: 1000,
            },
            #[cfg(windows)]
            Self::Amd(mode) => RationalRefreshRate {
                numerator: mode.refresh_hz,
                denominator: 1,
            },
        }
    }
}

enum PreparedMode {
    Nvidia {
        spec: CustomResolutionSpec,
        expected: CustomModeFingerprint,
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
        refresh_rate: RationalRefreshRate,
    },
    #[cfg(windows)]
    Amd {
        adl: AmdAdl,
        target: AmdDisplayTarget,
        refresh_hz: u32,
    },
}

struct PrimarySession {
    target: DriverDisplayTarget,
    backend: BackendSession,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryTarget {
    vendor: GpuVendor,
    gdi_device_name: String,
    monitor_device_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryEntry {
    target: RegistryTarget,
    identity: ModeIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CustomModeRegistry {
    schema_version: u32,
    entries: Vec<RegistryEntry>,
}

impl Default for CustomModeRegistry {
    fn default() -> Self {
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

pub fn enumerate_primary_modes() -> Result<DriverModeCatalog> {
    let mut session = open_primary_session()?;
    catalog_for_session(&mut session)
}

pub fn create_primary_modes(requests: &[CustomModeRequest]) -> Result<DriverModeCatalog> {
    validate_requests(requests)?;
    let mut session = open_primary_session()?;
    let prepared = session.prepare_modes(requests)?;
    let registry_path = registry_path()?;
    let mut registry = load_registry_from_path(&registry_path)?;
    validate_registry(&registry)?;
    let registry_target = session.registry_target();
    let existing = session.enumerate_modes()?;
    reconcile_registry(&mut registry, &registry_target, &existing);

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
            identity: mode.identity(),
        });
    }
    if let Err(error) = save_registry_to_path(&registry_path, &registry) {
        let rollback = session.rollback_modes(&created);
        return match rollback {
            Ok(()) => Err(error).context("保存 custom mode 归属失败；本批次已回滚"),
            Err(rollback_error) => {
                bail!("保存 custom mode 归属失败: {error:#}；回滚也失败: {rollback_error:#}")
            }
        };
    }

    catalog_for_session(&mut session)
}

pub fn delete_primary_mode(mode_id: &str, confirm_external: bool) -> Result<DriverModeCatalog> {
    if mode_id.is_empty() {
        bail!("custom mode ID 不能为空");
    }
    let mut session = open_primary_session()?;
    let registry_path = registry_path()?;
    let mut registry = load_registry_from_path(&registry_path)?;
    validate_registry(&registry)?;
    let registry_target = session.registry_target();
    let modes = session.enumerate_modes()?;
    reconcile_registry(&mut registry, &registry_target, &modes);

    let matches = modes
        .iter()
        .filter(|mode| stable_mode_id(&mode.identity()) == mode_id)
        .collect::<Vec<_>>();
    let [mode] = matches.as_slice() else {
        bail!("custom mode ID 应精确匹配 1 项，实际为 {}", matches.len());
    };
    let identity = mode.identity();
    let owned = registry
        .entries
        .iter()
        .any(|entry| entry.target == registry_target && entry.identity == identity);
    if !owned && !confirm_external {
        bail!("该 custom mode 不是由 ValStretch 创建，删除前需要用户确认");
    }

    session.delete_mode(mode)?;
    registry
        .entries
        .retain(|entry| !(entry.target == registry_target && entry.identity == identity));
    save_registry_to_path(&registry_path, &registry)
        .context("custom mode 已删除，但更新归属 registry 失败")?;
    catalog_for_session(&mut session)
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
                custom_resolution::enumerate_custom_modes(*display_id)
                    .map(|modes| modes.into_iter().map(BackendMode::Nvidia).collect())
            }
            #[cfg(windows)]
            BackendSession::Amd { adl, target, .. } => adl
                .enumerate_modes(target)
                .map(|modes| modes.into_iter().map(BackendMode::Amd).collect()),
        }
    }

    fn prepare_modes(&mut self, requests: &[CustomModeRequest]) -> Result<Vec<PreparedMode>> {
        match &mut self.backend {
            BackendSession::Nvidia {
                display_id,
                depth,
                refresh_rate,
            } => requests
                .iter()
                .map(|request| {
                    let spec = CustomResolutionSpec::new(
                        request.width,
                        request.height,
                        *depth,
                        *refresh_rate,
                    );
                    let expected = custom_resolution::prepare_custom_mode(*display_id, spec)?;
                    Ok(PreparedMode::Nvidia { spec, expected })
                })
                .collect(),
            #[cfg(windows)]
            BackendSession::Amd {
                adl,
                target,
                refresh_hz,
            } => requests
                .iter()
                .map(|request| {
                    adl.validate_mode(target, request.width, request.height, *refresh_hz)?;
                    Ok(PreparedMode::Amd {
                        width: request.width,
                        height: request.height,
                        refresh_hz: *refresh_hz,
                    })
                })
                .collect(),
        }
    }

    fn create_prepared(&mut self, prepared: PreparedMode) -> Result<BackendMode> {
        match (&mut self.backend, prepared) {
            (
                BackendSession::Nvidia { display_id, .. },
                PreparedMode::Nvidia { spec, expected },
            ) => {
                custom_resolution::create_and_apply_prepared_custom_mode(
                    *display_id,
                    spec,
                    &expected,
                )?;
                if let Err(error) = custom_resolution::revert_custom_display_trial(*display_id) {
                    let cleanup = custom_resolution::delete_custom_mode(*display_id, &expected);
                    return match cleanup {
                        Ok(()) => Err(error).context(
                            "NVIDIA custom mode 已保存但撤销 trial 失败；保存项已删除",
                        ),
                        Err(cleanup_error) => bail!(
                            "NVIDIA custom mode 已保存但撤销 trial 失败: {error:#}；删除保存项也失败: {cleanup_error:#}"
                        ),
                    };
                }
                Ok(BackendMode::Nvidia(expected))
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
                .map(BackendMode::Amd),
            _ => bail!("准备阶段与应用阶段的 GPU vendor 不一致"),
        }
    }

    fn delete_mode(&mut self, mode: &BackendMode) -> Result<()> {
        match (&mut self.backend, mode) {
            (BackendSession::Nvidia { display_id, .. }, BackendMode::Nvidia(mode)) => {
                custom_resolution::delete_custom_mode(*display_id, mode)
            }
            #[cfg(windows)]
            (BackendSession::Amd { adl, target, .. }, BackendMode::Amd(mode)) => {
                adl.delete_mode(target, mode)
            }
            _ => bail!("custom mode 与当前 GPU vendor 不一致"),
        }
    }

    fn rollback_modes(&mut self, modes: &[BackendMode]) -> Result<()> {
        let mut errors = Vec::new();
        for mode in modes.iter().rev() {
            if let Err(error) = self.delete_mode(mode) {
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
    let modes = session.enumerate_modes()?;
    let changed = reconcile_registry(&mut registry, &registry_target, &modes);
    if changed {
        save_registry_to_path(&registry_path, &registry)?;
    }

    let mut descriptors = modes
        .iter()
        .map(|mode| {
            let identity = mode.identity();
            let (width, height) = mode.dimensions();
            let refresh = mode.refresh_rate();
            let owned = registry
                .entries
                .iter()
                .any(|entry| entry.target == registry_target && entry.identity == identity);
            CustomModeDescriptor {
                id: stable_mode_id(&identity),
                vendor: session.target.vendor,
                width,
                height,
                refresh_numerator: refresh.numerator,
                refresh_denominator: refresh.denominator,
                refresh_label: format_refresh_rate(refresh),
                owned_by_valstretch: owned,
            }
        })
        .collect::<Vec<_>>();
    descriptors.sort_by_key(|mode| (mode.width, mode.height, mode.refresh_numerator));
    ensure_unique_ids(&descriptors)?;
    Ok(DriverModeCatalog {
        target: session.target.clone(),
        modes: descriptors,
    })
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
                refresh_rate: probe.refresh_rate,
            },
        });
    }

    #[cfg(windows)]
    {
        let nvidia_error = match &probe.nvidia_display_id {
            ProbeMapping::Failed(error) => error.clone(),
            ProbeMapping::Matched(_) => unreachable!(),
        };
        let adl = AmdAdl::load().with_context(|| {
            format!("主显示器不是可用的 NVIDIA 目标（{nvidia_error}），加载 AMD ADL2 也失败")
        })?;
        let target = adl
            .primary_target(&probe.gdi_device_name)
            .with_context(|| {
                format!("主显示器不是可用的 NVIDIA 目标（{nvidia_error}），AMD 映射也失败")
            })?;
        let refresh_hz = round_refresh_rate(probe.refresh_rate)?;
        Ok(PrimarySession {
            target: public_target(&probe, GpuVendor::Amd),
            backend: BackendSession::Amd {
                adl,
                target,
                refresh_hz,
            },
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
        if !seen.insert(*request) {
            bail!(
                "待创建列表包含重复分辨率: {}x{}",
                request.width,
                request.height
            );
        }
    }
    Ok(())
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

fn format_refresh_rate(refresh: RationalRefreshRate) -> String {
    if refresh.denominator == 0 {
        return "invalid".to_string();
    }
    let hz = refresh.numerator as f64 / refresh.denominator as f64;
    if (hz - hz.round()).abs() < 0.0005 {
        format!("{hz:.0} Hz")
    } else {
        format!("{hz:.3} Hz")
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

fn registry_path() -> Result<PathBuf> {
    dirs::config_dir()
        .map(|root| root.join("valstretch").join(REGISTRY_FILE_NAME))
        .context("无法获取用户配置目录")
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
    validate_registry(registry)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建 registry 目录失败: {}", parent.display()))?;
    }
    let text =
        serde_json::to_string_pretty(registry).context("序列化 custom mode registry 失败")?;
    fs::write(path, text)
        .with_context(|| format!("保存 custom mode registry 失败: {}", path.display()))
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
        if registry.entries[..index]
            .iter()
            .any(|previous| previous == entry)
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
) -> bool {
    let before = registry.entries.len();
    registry.entries.retain(|entry| {
        entry.target != *target || modes.iter().any(|mode| mode.identity() == entry.identity)
    });
    registry.entries.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn registry_round_trip_is_strict() {
        let path = std::env::temp_dir().join(format!(
            "valstretch-mode-registry-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let registry = CustomModeRegistry::default();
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
}
