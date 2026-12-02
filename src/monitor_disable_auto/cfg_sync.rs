//! 自动模式的 VALORANT 配置协作：按运行进程区服预检、修复与退出后重申 `GameUserSettings.ini`。

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

use crate::config;
use crate::process::{GameRegion, ValorantProcess};

use super::{MonitorDisableAutoConfig, MonitorDisableAutoEvent};

#[derive(Debug, Clone)]
pub(super) struct ConfigWarningDetail {
    pub(super) region: Option<GameRegion>,
    pub(super) detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SelectedProcessConfig {
    pub(super) config_root: Option<PathBuf>,
    pub(super) region: Option<GameRegion>,
    pub(super) detection_detail: String,
}

pub(super) fn config_warning_detail(error: &anyhow::Error, fallback: &str) -> String {
    config::format_config_error_for_user(error)
        .unwrap_or_else(|| format!("{fallback}：{}", error.root_cause()))
}

pub(super) fn select_process_config(
    cfg: &MonitorDisableAutoConfig,
    process: &ValorantProcess,
) -> SelectedProcessConfig {
    let region = process.region;
    let config_root = match region {
        Some(GameRegion::Cn) => process.live_root.clone().or_else(|| {
            (!cfg.config_root_cn.as_os_str().is_empty()).then(|| cfg.config_root_cn.clone())
        }),
        Some(GameRegion::Intl) => {
            (!cfg.config_root_intl.as_os_str().is_empty()).then(|| cfg.config_root_intl.clone())
        }
        None => None,
    };
    SelectedProcessConfig {
        config_root,
        region,
        detection_detail: process.region_detection.summary(),
    }
}

pub(super) fn optional_config_warning_with_targets(
    selected: &SelectedProcessConfig,
    window_mode: i32,
    fill: bool,
) -> Option<ConfigWarningDetail> {
    let Some(region) = selected.region else {
        return Some(ConfigWarningDetail {
            region: None,
            detail: format!(
                "无法从运行中的 VALORANT PID 确认区服，已跳过自动配置检查与修改。{}\n若希望自动修正 cfg，请确认使用受支持的 Riot Client/WeGame 安装布局，并在高级设置填写该区服目录；处理后关闭并重新开启自动模式重试。若网吧或云端环境隐藏进程路径且父进程也不可见，需要启动环境提供可区分的进程路径或父进程；本次 Monitor 和显示模式流程不受影响。",
                selected.detection_detail,
            ),
        });
    };
    let Some(root) = selected.config_root.as_deref() else {
        return Some(ConfigWarningDetail {
            region: Some(region),
            detail: format!(
                "未配置{}对应目录，已跳过自动配置检查与修改。{}\n请在高级设置中自动检测或浏览选择该区服的配置目录，然后关闭并重新开启自动模式重试。",
                region.name(),
                selected.detection_detail
            ),
        });
    };

    match ensure_region_config_ready(root, region, window_mode, fill) {
        Ok(Some(_)) => None,
        Ok(None) => Some(ConfigWarningDetail {
            region: Some(region),
            detail: format!(
                "未找到{}实际使用的 GameUserSettings.ini，已跳过自动配置修改。{}\n请启动该区服 VALORANT，进入主界面保存一项游戏设置并正常退出，再重新检测目录并关闭后重新开启自动模式重试。",
                region.name(),
                selected.detection_detail
            ),
        }),
        Err(error) => {
            log::warn!(
                "自动检查或修改{}配置失败（目录 {}）: {error:#}",
                region.name(),
                root.display()
            );
            Some(ConfigWarningDetail {
                region: Some(region),
                detail: config_warning_detail(&error, "自动配置检查或修改失败"),
            })
        }
    }
}

fn ensure_region_config_ready(
    config_root: &Path,
    region: GameRegion,
    window_mode: i32,
    fill: bool,
) -> Result<Option<config::MonitorAutoConfigReport>> {
    let report =
        config::inspect_monitor_auto_config_with_targets(config_root, region, window_mode, fill);
    match report.status {
        config::MonitorAutoConfigStatus::RootNotConfigured
        | config::MonitorAutoConfigStatus::EffectiveConfigNotFound => Ok(None),
        config::MonitorAutoConfigStatus::ReadFailed => {
            bail!("读取配置失败: {}", report.diagnostics.join("; "))
        }
        config::MonitorAutoConfigStatus::NonCompliant => {
            config::repair_monitor_auto_config_files_with_targets(
                config_root,
                region,
                window_mode,
                fill,
            )
            .with_context(|| format!("自动修改{}配置失败", region.name()))
            .map(Some)
        }
        config::MonitorAutoConfigStatus::Compliant => Ok(Some(report)),
    }
}

pub(super) fn reassert_monitor_auto_config_after_exit<F>(
    config_root: &Path,
    region: GameRegion,
    window_mode: i32,
    fill: bool,
    callback: &F,
) -> Result<()>
where
    F: Fn(MonitorDisableAutoEvent),
{
    let report = config::repair_monitor_auto_config_files_with_targets(
        config_root,
        region,
        window_mode,
        fill,
    )
    .with_context(|| format!("重新写入并检查{}配置失败", region.name()))?;
    callback(MonitorDisableAutoEvent::ConfigReasserted {
        files: report.files.len(),
    });
    Ok(())
}
