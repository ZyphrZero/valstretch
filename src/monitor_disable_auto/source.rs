//! Immutable physical identity for one automatic display transaction.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::display_target::{self, DisplayTargetProbe, ProbeMapping};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplaySource {
    pub monitor_device_path: String,
    pub monitor_instance_id: String,
}

impl DisplaySource {
    pub fn validate(&self) -> Result<()> {
        if self.monitor_device_path.trim().is_empty() || self.monitor_instance_id.trim().is_empty()
        {
            bail!("自动事务缺少完整的物理显示器身份；请保留恢复记录和诊断报告，联系开发者核对原显示器后再重试，不能按 DISPLAY 编号猜测恢复目标");
        }
        Ok(())
    }

    pub fn capture(gdi_device_name: &str) -> Result<Self> {
        let targets = display_target::probe_active_display_targets().with_context(|| {
            format!("读取显示源 {gdi_device_name} 的物理身份失败；请确认显示器已连接并在 Windows 显示设置中可见，刷新分辨率列表后重新开启自动模式")
        })?;
        crate::diagnostics::record(
            "auto_display_source_capture",
            serde_json::json!({
                "gdi_device_name":gdi_device_name, "targets":targets,
            }),
        );
        Self::capture_from(gdi_device_name, &targets)
    }

    fn capture_from(gdi_device_name: &str, targets: &[DisplayTargetProbe]) -> Result<Self> {
        let matches = targets
            .iter()
            .filter(|target| {
                target.target_available
                    && target.gdi_device_name.eq_ignore_ascii_case(gdi_device_name)
            })
            .collect::<Vec<_>>();
        let [target] = matches.as_slice() else {
            bail!("显示源 {gdi_device_name} 对应 {} 个活动显示目标，无法唯一保存恢复身份；请在 Windows 显示设置中确认目标显示器独立显示，刷新分辨率列表后重新开启自动模式", matches.len());
        };
        let monitor = match &target.monitor {
            ProbeMapping::Matched(monitor) => monitor,
            ProbeMapping::Failed(error) => bail!("显示源 {gdi_device_name} 的 Monitor 身份读取失败：{error}。请先在设备管理器启用该显示器，确认连接正常后刷新列表并重新开启自动模式"),
        };
        if !monitor.started
            || !monitor
                .interface_path
                .eq_ignore_ascii_case(&target.monitor_device_path)
        {
            bail!("显示源 {gdi_device_name} 的 Monitor 未启动或接口身份不一致；请先在设备管理器启用该显示器，刷新显示器状态后重新开启自动模式");
        }
        let source = Self {
            monitor_device_path: target.monitor_device_path.to_ascii_uppercase(),
            monitor_instance_id: monitor.instance_id.to_ascii_uppercase(),
        };
        source.validate()?;
        Ok(source)
    }

    pub fn resolve(&self) -> Result<String> {
        let targets = display_target::probe_active_display_targets()
            .context("读取恢复显示路径失败；请确认显示器在 Windows 显示设置中可见，再重新开启自动模式重试恢复")?;
        crate::diagnostics::record(
            "auto_display_source_resolve",
            serde_json::json!({
                "source":self, "targets":targets,
            }),
        );
        self.resolve_from(&targets)
    }

    fn resolve_from(&self, targets: &[DisplayTargetProbe]) -> Result<String> {
        self.validate()?;
        let matches = targets
            .iter()
            .filter(|target| {
                target.target_available
                    && !target.gdi_device_name.is_empty()
                    && target
                        .monitor_device_path
                        .eq_ignore_ascii_case(&self.monitor_device_path)
                    && matches!(&target.monitor, ProbeMapping::Matched(monitor)
                    if monitor.instance_id.eq_ignore_ascii_case(&self.monitor_instance_id))
            })
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [target] => Ok(target.gdi_device_name.clone()),
            [] => bail!("找不到事务保存的物理显示器 {}（{}）；请确认原显示器已连接并启用，再重新开启自动模式重试恢复。若更换接口或重装驱动后设备身份已改变，请保留恢复记录和诊断报告，联系开发者核对身份；不会按 DISPLAY 编号或型号猜测", self.monitor_instance_id, self.monitor_device_path),
            _ => bail!("事务保存的物理显示器 {} 匹配到 {} 个活动显示目标；请在 Windows 显示设置中检查重复或复制显示连接，确认唯一目标后重新开启自动模式重试恢复", self.monitor_instance_id, matches.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_target::{MonitorDeviceIdentity, RationalRefreshRate};

    fn probe(gdi: &str, path: &str) -> DisplayTargetProbe {
        DisplayTargetProbe {
            gdi_device_name: gdi.into(),
            monitor_device_path: path.into(),
            monitor: ProbeMapping::Matched(MonitorDeviceIdentity {
                interface_path: path.into(),
                instance_id: "MONITOR-A".into(),
                devnode_status: 0,
                problem_code: 0,
                started: true,
            }),
            adapter_device_path: "adapter".into(),
            monitor_friendly_name: "monitor".into(),
            adapter_luid_high: 0,
            adapter_luid_low: 1,
            source_id: 0,
            target_id: 1,
            is_primary: true,
            target_available: true,
            path_flags: 1,
            width: 2560,
            height: 1440,
            bits_per_pixel: 32,
            refresh_rate: RationalRefreshRate {
                numerator: 400,
                denominator: 1,
            },
            output_technology: 0,
            rotation: 0,
            scaling: 0,
            adapter: ProbeMapping::Failed("unused".into()),
            nvidia_display_id: ProbeMapping::Failed("unused".into()),
        }
    }

    #[test]
    fn saved_identity_survives_gdi_renumbering_without_any_mode_registry() {
        let source =
            DisplaySource::capture_from("DISPLAY29", &[probe("DISPLAY29", "path-a")]).unwrap();
        let saved = serde_json::to_string(&source).unwrap();
        let source: DisplaySource = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            source
                .resolve_from(&[probe("DISPLAY29", "other"), probe("DISPLAY1", "PATH-A")])
                .unwrap(),
            "DISPLAY1"
        );
    }

    #[test]
    fn capture_rejects_missing_identity_and_cloned_sources() {
        assert!(DisplaySource::capture_from("DISPLAY1", &[probe("DISPLAY1", "")]).is_err());
        assert!(DisplaySource::capture_from(
            "DISPLAY1",
            &[probe("DISPLAY1", "a"), probe("DISPLAY1", "b")]
        )
        .is_err());
    }

    #[test]
    fn recovery_rejects_recycled_gdi_and_changed_device_instance() {
        let source = DisplaySource::capture_from("DISPLAY1", &[probe("DISPLAY1", "a")]).unwrap();
        assert!(source.resolve_from(&[probe("DISPLAY1", "b")]).is_err());
        let mut changed = probe("DISPLAY1", "a");
        if let ProbeMapping::Matched(monitor) = &mut changed.monitor {
            monitor.instance_id = "MONITOR-B".into();
        }
        assert!(source.resolve_from(&[changed]).is_err());
        assert!(source
            .resolve_from(&[probe("DISPLAY1", "a"), probe("DISPLAY2", "a")])
            .is_err());
    }
}
