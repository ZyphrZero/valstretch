use super::cfg_sync::*;
use super::transaction::*;
use super::*;
use crate::config;
use crate::display::AvailableDisplayMode;
use crate::display::DisplayModeSnapshot;
use crate::driver_modes::GpuVendor;
use crate::driver_modes::ResolvedDriverMode;
use crate::monitor_device::MonitorDeviceState;
use crate::process::{GameRegion, ValorantProcess};
use crate::process::{
    RegionDetection, RegionEvidence, RegionEvidenceConfidence, RegionEvidenceSource,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn write_non_compliant_intl_config(tag: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "valstretch_{tag}_{}_{}",
        std::process::id(),
        transaction_id()
    ));
    let ini_dir = config::config_dir(&root).join("WindowsClient");
    std::fs::create_dir_all(&ini_dir).unwrap();
    let ini = ini_dir.join("GameUserSettings.ini");
    std::fs::write(
        &ini,
        "[/Script/ShooterGame.ShooterGameUserSettings]\n\
bShouldLetterbox=True\n\
bLastConfirmedShouldLetterbox=True\n\
FullscreenMode=0\n",
    )
    .unwrap();
    (root, ini)
}

fn make_test_file_writable(path: &std::path::Path) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() | 0o200);
    }
    #[cfg(not(unix))]
    {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
    }
    std::fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn pending_recovery_failure_message_keeps_the_cause_and_gives_plain_recovery_steps() {
    let error = anyhow!("Windows 未返回显示模式（EnumDisplaySettingsW 返回 FALSE）");
    let message = pending_recovery_failure_message(&error);

    assert!(message.contains("上次自动拉伸没有完整恢复"));
    assert!(message.contains("完全退出 VALORANT"));
    assert!(message.contains("设置 > 系统 > 显示"));
    assert!(message.contains("设备管理器 > 监视器"));
    assert!(message.contains("重启 Windows 完成显示拓扑重建"));
    assert!(message.contains("重新开启自动模式重试恢复"));
    assert!(message.contains("恢复记录已保留，请勿删除"));
    assert!(message.contains("Windows 未返回显示模式"));
}

fn resolved(id: &str, width: u32, height: u32) -> ResolvedDriverMode {
    ResolvedDriverMode {
        mode_id: id.to_string(),
        vendor: GpuVendor::Nvidia,
        gdi_device_name: r"\\.\DISPLAY1".to_string(),
        display_mode: AvailableDisplayMode {
            width,
            height,
            bits_per_pixel: 32,
            display_frequency: 240,
        },
        refresh_numerator: 240,
        refresh_denominator: 1,
    }
}

pub(super) fn sample_journal() -> MonitorDisableAutoJournal {
    MonitorDisableAutoJournal {
        schema_version: JOURNAL_SCHEMA_VERSION,
        transaction_id: transaction_id(),
        phase: MonitorAutoTransactionPhase::Prepared,
        game_pid: 42,
        monitors: vec![
            MonitorDeviceState {
                instance_id: "MONITOR-A".to_string(),
                devnode_status: 1,
                problem_code: 0,
                started: true,
                disableable: true,
            },
            MonitorDeviceState {
                instance_id: "MONITOR-B".to_string(),
                devnode_status: 1,
                problem_code: 0,
                started: true,
                disableable: true,
            },
        ],
        original_display_mode: DisplayModeSnapshot {
            gdi_device_name: r"\\.\DISPLAY1".to_string(),
            width: 2560,
            height: 1440,
            bits_per_pixel: 32,
            display_frequency: 240,
            display_flags: 0,
            orientation: 0,
            fixed_output: 0,
            position_x: 0,
            position_y: 0,
        },
        display_source: sample_source(),
        guide_mode: resolved("guide", 1280, 882),
        target_mode: resolved("target", 1440, 1080),
    }
}

fn sample_source() -> DisplaySource {
    DisplaySource {
        monitor_device_path: "physical-monitor-a".into(),
        monitor_instance_id: "MONITOR-A".into(),
    }
}

#[test]
fn rechecked_session_follows_verified_physical_display_across_repeated_cycles() {
    let mut prepared = PreparedSession {
        guide_mode: resolved("guide", 1280, 882),
        target_mode: resolved("target", 1440, 1080),
        display_source: sample_source(),
    };
    for current_gdi in [r"\\.\DISPLAY29", r"\\.\DISPLAY1", r"\\.\DISPLAY3"] {
        let mut guide = prepared.guide_mode.clone();
        let mut target = prepared.target_mode.clone();
        guide.gdi_device_name = current_gdi.to_string();
        target.gdi_device_name = current_gdi.to_string();
        prepared = validate_rechecked_session(&prepared, current_gdi, guide, target).unwrap();
        assert_eq!(prepared.guide_mode.gdi_device_name, current_gdi);
        assert_eq!(prepared.target_mode.gdi_device_name, current_gdi);
    }
}

#[test]
fn rechecked_session_rejects_changed_mode_or_a_different_primary_display() {
    let prepared = PreparedSession {
        guide_mode: resolved("guide", 1280, 882),
        target_mode: resolved("target", 1440, 1080),
        display_source: sample_source(),
    };
    let current_gdi = r"\\.\DISPLAY2";
    let mut guide = prepared.guide_mode.clone();
    let mut target = prepared.target_mode.clone();
    guide.gdi_device_name = current_gdi.to_string();
    target.gdi_device_name = current_gdi.to_string();
    for field in [
        "mode_id",
        "width",
        "depth",
        "frequency",
        "refresh",
        "vendor",
        "display",
    ] {
        let mut changed = target.clone();
        match field {
            "mode_id" => changed.mode_id = "different-target".to_string(),
            "width" => changed.display_mode.width = 1280,
            "depth" => changed.display_mode.bits_per_pixel = 16,
            "frequency" => changed.display_mode.display_frequency = 144,
            "refresh" => changed.refresh_numerator = 239,
            "vendor" => changed.vendor = GpuVendor::Amd,
            "display" => changed.gdi_device_name = prepared.target_mode.gdi_device_name.clone(),
            _ => unreachable!(),
        }
        assert!(
            validate_rechecked_session(&prepared, current_gdi, guide.clone(), changed).is_err(),
            "{field}"
        );
    }
    assert!(validate_rechecked_session(
        &prepared,
        current_gdi,
        prepared.guide_mode.clone(),
        prepared.target_mode.clone(),
    )
    .is_err());
}

#[test]
fn enabling_auto_repairs_a_detected_non_compliant_config() {
    let (root, ini) = write_non_compliant_intl_config("auto_enable_repair");
    let cfg = MonitorDisableAutoConfig {
        config_root_cn: PathBuf::new(),
        config_root_intl: root.clone(),
        target_mode_id: "target".to_string(),
        guide_delay: Duration::from_secs(1),
        poll_interval: Duration::from_millis(500),
        modify_cfg: true,
        window_mode: 1,
        fill: true,
    };

    let process = ValorantProcess {
        pid: 1,
        exe: None,
        live_root: Some(root.clone()),
        region: Some(GameRegion::Intl),
        region_detection: RegionDetection::default(),
    };
    let selected = select_process_config(&cfg, &process);
    assert!(optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill).is_none());

    let report = config::inspect_monitor_auto_config(&root, GameRegion::Intl);
    assert!(report.is_compliant());
    let repaired = std::fs::read_to_string(&ini).unwrap();
    assert!(repaired.contains("bShouldLetterbox=False"));
    assert!(repaired.contains("bLastConfirmedShouldLetterbox=False"));
    assert!(repaired.contains("FullscreenMode=1"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn enabling_auto_reports_the_read_only_config_path() {
    let (root, ini) = write_non_compliant_intl_config("auto_enable_read_only");
    let mut permissions = std::fs::metadata(&ini).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&ini, permissions).unwrap();
    let cfg = MonitorDisableAutoConfig {
        config_root_cn: PathBuf::new(),
        config_root_intl: root.clone(),
        target_mode_id: "target".to_string(),
        guide_delay: Duration::from_secs(1),
        poll_interval: Duration::from_millis(500),
        modify_cfg: true,
        window_mode: 1,
        fill: true,
    };

    let process = ValorantProcess {
        pid: 1,
        exe: None,
        live_root: Some(root.clone()),
        region: Some(GameRegion::Intl),
        region_detection: RegionDetection::default(),
    };
    let selected = select_process_config(&cfg, &process);
    let warnings = optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill)
        .into_iter()
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 1);
    assert!(!warnings[0].detail.contains("自动配置检查或修改失败"));
    assert!(warnings[0].detail.starts_with("需要处理：\n- 配置文件："));
    assert!(warnings[0]
        .detail
        .contains("\n原因：配置文件带有“只读”属性。"));
    assert!(warnings[0].detail.contains("\n处理步骤："));
    assert!(warnings[0].detail.contains("\n技术详情："));
    assert!(warnings[0].detail.contains(&ini.display().to_string()));

    make_test_file_writable(&ini);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn missing_bound_config_is_a_warning_and_does_not_block_auto() {
    let cfg = MonitorDisableAutoConfig {
        config_root_cn: PathBuf::new(),
        config_root_intl: PathBuf::new(),
        target_mode_id: "target".to_string(),
        guide_delay: Duration::from_secs(1),
        poll_interval: Duration::from_millis(250),
        modify_cfg: true,
        window_mode: 1,
        fill: true,
    };

    validate_runtime_config(&cfg).unwrap();
    let process = ValorantProcess {
        pid: 1,
        exe: None,
        live_root: None,
        region: None,
        region_detection: RegionDetection::default(),
    };
    let selected = select_process_config(&cfg, &process);
    let warnings = optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill)
        .into_iter()
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].region, None);
    assert!(warnings[0]
        .detail
        .contains("无法从运行中的 VALORANT PID 确认区服"));
}

#[test]
fn dual_configured_roots_never_replace_missing_or_conflicting_process_evidence() {
    let base = std::env::temp_dir().join(format!(
        "valstretch_dual_region_roots_{}_{}",
        std::process::id(),
        transaction_id()
    ));
    let cn_root = base.join("configured-cn");
    let intl_root = base.join("configured-intl");
    std::fs::create_dir_all(&cn_root).unwrap();
    std::fs::create_dir_all(&intl_root).unwrap();
    let cfg = MonitorDisableAutoConfig {
        config_root_cn: cn_root.clone(),
        config_root_intl: intl_root.clone(),
        target_mode_id: "target".to_string(),
        guide_delay: Duration::from_secs(1),
        poll_interval: Duration::from_millis(250),
        modify_cfg: true,
        window_mode: 1,
        fill: true,
    };
    let cn_live_root = PathBuf::from(r"F:\ACLOS\Tencent Games\VALORANT\live");
    let intl_live_root = PathBuf::from(r"F:\Riot Games\VALORANT\live");
    let cn_process = ValorantProcess {
        pid: 10,
        exe: None,
        live_root: Some(cn_live_root.clone()),
        region: Some(GameRegion::Cn),
        region_detection: RegionDetection::default(),
    };
    let intl_process = ValorantProcess {
        pid: 20,
        exe: None,
        live_root: Some(intl_live_root),
        region: Some(GameRegion::Intl),
        region_detection: RegionDetection::default(),
    };

    assert_eq!(
        select_process_config(&cfg, &cn_process).config_root,
        Some(cn_live_root)
    );
    assert_eq!(
        select_process_config(&cfg, &intl_process).config_root,
        Some(intl_root.clone())
    );

    let multi_pid_process = process::select_process_for_monitor(
        &[cn_process.clone(), intl_process.clone()],
        &HashSet::new(),
        None,
    )
    .unwrap();
    assert_eq!(multi_pid_process.region, None);
    let multi_pid_config = select_process_config(&cfg, &multi_pid_process);
    assert_eq!(multi_pid_config.config_root, None);
    assert!(multi_pid_config
        .detection_detail
        .contains("多个 VALORANT PID"));

    let unknown_process = ValorantProcess {
        pid: 30,
        exe: None,
        live_root: Some(PathBuf::from(r"F:\ACLOS\Tencent Games\VALORANT\live")),
        region: None,
        region_detection: RegionDetection::default(),
    };
    let unknown = select_process_config(&cfg, &unknown_process);
    assert_eq!(unknown.config_root, None);
    assert!(optional_config_warning_with_targets(&unknown, cfg.window_mode, cfg.fill).is_some());

    let conflict_process = ValorantProcess {
        pid: 40,
        exe: None,
        live_root: Some(PathBuf::from(r"F:\Riot Games\VALORANT\live")),
        region: None,
        region_detection: RegionDetection {
            evidence: vec![
                RegionEvidence {
                    region: GameRegion::Cn,
                    source: RegionEvidenceSource::ParentProcess,
                    confidence: RegionEvidenceConfidence::High,
                    detail: "WeGame 祖先进程".to_string(),
                },
                RegionEvidence {
                    region: GameRegion::Intl,
                    source: RegionEvidenceSource::ProcessPath,
                    confidence: RegionEvidenceConfidence::High,
                    detail: "Riot Games 进程路径".to_string(),
                },
            ],
            conflict: true,
            ..RegionDetection::default()
        },
    };
    let conflict = select_process_config(&cfg, &conflict_process);
    assert_eq!(conflict.config_root, None);
    assert_eq!(conflict.region, None);
    assert!(optional_config_warning_with_targets(&conflict, cfg.window_mode, cfg.fill).is_some());

    assert!(cn_root.is_dir());
    assert!(intl_root.is_dir());
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn config_reassertion_waits_until_other_valorant_pids_exit() {
    let processes = [
        ValorantProcess {
            pid: 10,
            exe: None,
            live_root: None,
            region: Some(GameRegion::Cn),
            region_detection: RegionDetection::default(),
        },
        ValorantProcess {
            pid: 20,
            exe: None,
            live_root: None,
            region: Some(GameRegion::Intl),
            region_detection: RegionDetection::default(),
        },
    ];

    assert_eq!(other_running_game_pid(&processes, 10), Some(20));
    assert_eq!(other_running_game_pid(&processes[..1], 10), None);
}

#[test]
fn disabled_cfg_modification_skips_all_config_checks() {
    let cfg = MonitorDisableAutoConfig {
        config_root_cn: PathBuf::from("missing-cn-root"),
        config_root_intl: PathBuf::from("missing-intl-root"),
        target_mode_id: "target".to_string(),
        guide_delay: Duration::from_secs(1),
        poll_interval: Duration::from_millis(250),
        modify_cfg: false,
        window_mode: 0,
        fill: false,
    };

    validate_runtime_config(&cfg).unwrap();
}

#[derive(Default)]
struct FakeOps {
    calls: Vec<String>,
    stopped: HashSet<String>,
    not_present: HashSet<String>,
    fail_enumerate_monitors: bool,
    fail_window_ready: bool,
    fail_window_mode: bool,
    composition_warning: Option<String>,
    fail_disable: Option<String>,
    fail_apply_id: Option<String>,
    fail_enable: Option<String>,
    fail_restore: bool,
    restored_source: Option<DisplaySource>,
}

impl TransactionOps for FakeOps {
    fn wait_for_game_window_ready(
        &mut self,
        _pid: u32,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        self.calls.push("wait-window-ready".to_string());
        if should_abort() {
            bail!("injected abort while waiting for window");
        }
        if self.fail_window_ready {
            bail!("injected window ready failure");
        }
        Ok(())
    }

    fn enumerate_present_monitors(&mut self) -> Result<Vec<MonitorDeviceState>> {
        self.calls.push("enumerate-monitors".to_string());
        if self.fail_enumerate_monitors {
            bail!("injected monitor enumeration failure");
        }
        Ok(["MONITOR-A", "MONITOR-B"]
            .into_iter()
            .filter(|instance_id| !self.not_present.contains(*instance_id))
            .map(|instance_id| {
                let started = !self.stopped.contains(instance_id);
                MonitorDeviceState {
                    instance_id: instance_id.to_string(),
                    devnode_status: u32::from(started),
                    problem_code: 0,
                    started,
                    disableable: started,
                }
            })
            .collect())
    }

    fn disable_monitor(&mut self, instance_id: &str) -> Result<()> {
        self.calls.push(format!("disable:{instance_id}"));
        if self.fail_disable.as_deref() == Some(instance_id) {
            bail!("injected disable failure");
        }
        self.stopped.insert(instance_id.to_string());
        Ok(())
    }

    fn enable_monitor(&mut self, instance_id: &str) -> Result<()> {
        self.calls.push(format!("enable:{instance_id}"));
        if self.fail_enable.as_deref() == Some(instance_id) {
            bail!("injected enable failure");
        }
        self.stopped.remove(instance_id);
        Ok(())
    }

    fn apply_mode(&mut self, mode: &ResolvedDriverMode) -> Result<()> {
        self.calls.push(format!("mode:{}", mode.mode_id));
        if self.fail_apply_id.as_deref() == Some(mode.mode_id.as_str()) {
            bail!("injected mode failure");
        }
        Ok(())
    }

    fn wait_for_game_window_mode(
        &mut self,
        _pid: u32,
        mode: &ResolvedDriverMode,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<Option<String>> {
        self.calls.push(format!(
            "wait-window-mode:{}x{}",
            mode.display_mode.width, mode.display_mode.height
        ));
        if should_abort() {
            bail!("injected abort while waiting for window mode");
        }
        if self.fail_window_mode {
            bail!("injected window mode failure");
        }
        Ok(self.composition_warning.clone())
    }

    fn wait_for_guide_delay(
        &mut self,
        delay: Duration,
        should_abort: &mut dyn FnMut() -> bool,
    ) -> Result<()> {
        self.calls
            .push(format!("wait-guide-delay:{}ms", delay.as_millis()));
        if should_abort() {
            bail!("injected abort while waiting for guide delay");
        }
        Ok(())
    }

    fn restore_display(
        &mut self,
        _original: &DisplayModeSnapshot,
        source: &DisplaySource,
    ) -> Result<()> {
        self.calls.push("restore-display".to_string());
        self.restored_source = Some(source.clone());
        if self.fail_restore {
            bail!("injected display restore failure");
        }
        Ok(())
    }
}

#[test]
fn successful_transaction_order_is_snapshot_disable_guide_target_enable_restore() {
    let mut journal = sample_journal();
    let mut ops = FakeOps::default();
    let composition_warning = apply_external_state(
        &mut journal,
        &mut ops,
        Duration::from_secs(1),
        || false,
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(composition_warning.is_none());
    assert_eq!(
        ops.calls,
        [
            "wait-window-ready",
            "disable:MONITOR-A",
            "disable:MONITOR-B",
            "mode:guide",
            "wait-window-mode:1280x882",
            "wait-guide-delay:1000ms",
            "mode:target"
        ]
    );

    let errors = restore_external_state(&journal, &mut ops);
    assert!(errors.is_empty());
    assert_eq!(
        &ops.calls[7..],
        [
            "enumerate-monitors",
            "enable:MONITOR-B",
            "enable:MONITOR-A",
            "restore-display"
        ]
    );
    assert_eq!(ops.restored_source, Some(journal.display_source));
}

#[test]
fn pre_stopped_monitors_are_rejected_with_manual_disable_guidance() {
    let mut journal = sample_journal();
    for monitor in &mut journal.monitors {
        monitor.devnode_status = 0;
        monitor.problem_code = CONFIG_MANAGER_PROBLEM_DISABLED;
        monitor.started = false;
        monitor.disableable = false;
    }
    validate_monitor_states(&journal.monitors).unwrap();
    let error = ensure_all_monitors_started_for_auto(&journal.monitors).unwrap_err();
    let detail = error.to_string();
    assert!(detail.contains("检测到 2 个 Monitor 未启动"));
    assert!(detail.contains("其中 2 个已在设备管理器中被禁用"));
    assert!(detail.contains("自动模式会自行禁用并恢复监视器"));
    assert!(detail.contains("请不要在设备管理器中手动禁用监视器"));
    assert!(detail.contains("请先重新启用全部 Monitor"));
    assert!(detail.contains("完全退出 VALORANT 并重新启动游戏"));
}

#[test]
fn mixed_monitor_states_are_rejected_before_the_cycle() {
    let mut journal = sample_journal();
    journal.monitors[1].devnode_status = 0;
    journal.monitors[1].problem_code = CONFIG_MANAGER_PROBLEM_DISABLED;
    journal.monitors[1].started = false;
    journal.monitors[1].disableable = false;
    validate_monitor_states(&journal.monitors).unwrap();

    let error = ensure_all_monitors_started_for_auto(&journal.monitors).unwrap_err();
    let detail = error.to_string();
    assert!(detail.contains("检测到 1 个 Monitor 未启动"));
    assert!(detail.contains("其中 1 个已在设备管理器中被禁用"));
}

#[test]
fn guide_or_target_failure_stops_later_steps() {
    let mut guide_journal = sample_journal();
    let mut guide_ops = FakeOps {
        fail_apply_id: Some("guide".to_string()),
        ..FakeOps::default()
    };
    assert!(apply_external_state(
        &mut guide_journal,
        &mut guide_ops,
        Duration::from_secs(1),
        || false,
        |_, _| Ok(()),
    )
    .is_err());
    assert!(!guide_ops.calls.contains(&"mode:target".to_string()));

    let mut target_journal = sample_journal();
    let mut target_ops = FakeOps {
        fail_apply_id: Some("target".to_string()),
        ..FakeOps::default()
    };
    assert!(apply_external_state(
        &mut target_journal,
        &mut target_ops,
        Duration::from_secs(1),
        || false,
        |_, _| Ok(())
    )
    .is_err());
    assert_eq!(target_ops.calls.last().unwrap(), "mode:target");
}

#[test]
fn window_readiness_and_guide_adoption_failures_stop_later_steps() {
    let mut ready_journal = sample_journal();
    let mut ready_ops = FakeOps {
        fail_window_ready: true,
        ..FakeOps::default()
    };
    assert!(apply_external_state(
        &mut ready_journal,
        &mut ready_ops,
        Duration::from_secs(1),
        || false,
        |_, _| Ok(()),
    )
    .is_err());
    assert_eq!(ready_ops.calls, ["wait-window-ready"]);

    let mut guide_journal = sample_journal();
    let mut guide_ops = FakeOps {
        fail_window_mode: true,
        ..FakeOps::default()
    };
    assert!(apply_external_state(
        &mut guide_journal,
        &mut guide_ops,
        Duration::from_secs(1),
        || false,
        |_, _| Ok(()),
    )
    .is_err());
    assert!(guide_ops.calls.contains(&"mode:guide".to_string()));
    assert!(guide_ops
        .calls
        .contains(&"wait-window-mode:1280x882".to_string()));
    assert!(!guide_ops.calls.contains(&"mode:target".to_string()));
}

#[test]
fn guide_composition_unavailable_warns_but_keeps_precisely_verified_transaction_running() {
    let mut journal = sample_journal();
    let mut ops = FakeOps {
        composition_warning: Some("DWM_E_COMPOSITIONDISABLED (0x80263001)".to_string()),
        ..FakeOps::default()
    };

    let warning = apply_external_state(
        &mut journal,
        &mut ops,
        Duration::from_secs(1),
        || false,
        |_, _| Ok(()),
    )
    .unwrap();

    assert_eq!(
        warning.as_deref(),
        Some("DWM_E_COMPOSITIONDISABLED (0x80263001)")
    );
    assert!(ops.calls.contains(&"wait-window-mode:1280x882".to_string()));
    assert!(ops.calls.contains(&"wait-guide-delay:1000ms".to_string()));
    assert_eq!(ops.calls.last().unwrap(), "mode:target");
}

#[test]
fn partial_disable_failure_is_recoverable_in_reverse_order() {
    let mut journal = sample_journal();
    let mut ops = FakeOps {
        fail_disable: Some("MONITOR-B".to_string()),
        ..FakeOps::default()
    };
    assert!(apply_external_state(
        &mut journal,
        &mut ops,
        Duration::from_secs(1),
        || false,
        |_, _| Ok(())
    )
    .is_err());
    let errors = restore_external_state(&journal, &mut ops);
    assert!(errors.is_empty());
    assert!(ops.calls.ends_with(&[
        "enumerate-monitors".to_string(),
        "enable:MONITOR-A".to_string(),
        "restore-display".to_string(),
    ]));
}

#[test]
fn recovery_attempts_every_monitor_and_display_after_monitor_failure() {
    let journal = sample_journal();
    let mut ops = FakeOps {
        stopped: ["MONITOR-A".to_string(), "MONITOR-B".to_string()]
            .into_iter()
            .collect(),
        fail_enable: Some("MONITOR-B".to_string()),
        fail_restore: true,
        ..FakeOps::default()
    };

    let errors = restore_external_state(&journal, &mut ops);

    assert_eq!(errors.len(), 2);
    assert!(ops.calls.contains(&"enable:MONITOR-A".to_string()));
    assert_eq!(ops.calls.last().unwrap(), "restore-display");
}

#[test]
fn recovery_accepts_non_persistent_monitor_instances_removed_by_reboot() {
    let journal = sample_journal();
    let mut ops = FakeOps {
        not_present: ["MONITOR-A".to_string(), "MONITOR-B".to_string()]
            .into_iter()
            .collect(),
        ..FakeOps::default()
    };

    let errors = restore_external_state(&journal, &mut ops);

    assert!(errors.is_empty());
    assert!(!ops.calls.iter().any(|call| call.starts_with("enable:")));
    assert_eq!(ops.calls.last().unwrap(), "restore-display");
}

#[test]
fn recovery_preserves_enumeration_failure_and_still_restores_display() {
    let journal = sample_journal();
    let mut ops = FakeOps {
        fail_enumerate_monitors: true,
        ..FakeOps::default()
    };

    let errors = restore_external_state(&journal, &mut ops);

    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("injected monitor enumeration failure"));
    assert_eq!(ops.calls.last().unwrap(), "restore-display");
}

#[test]
fn abort_between_steps_does_not_apply_later_mode() {
    let mut journal = sample_journal();
    let mut ops = FakeOps::default();
    let mut checks = 0;
    let result = apply_external_state(
        &mut journal,
        &mut ops,
        Duration::from_secs(1),
        || {
            checks += 1;
            checks >= 3
        },
        |_, _| Ok(()),
    );

    assert!(result.is_err());
    assert!(!ops.calls.iter().any(|call| call.starts_with("mode:")));
}

#[test]
fn guide_delay_wait_aborts_responsively() {
    let mut ops = SystemTransactionOps;
    let started = Instant::now();
    let mut checks = 0;

    let result = ops.wait_for_guide_delay(Duration::from_secs(5), &mut || {
        checks += 1;
        checks >= 2
    });

    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn confirmed_game_exit_reasserts_and_rechecks_config() {
    use std::cell::Cell;

    let root = std::env::temp_dir().join(format!(
        "valstretch-monitor-auto-reassert-{}",
        transaction_id()
    ));
    let windows_client = root.join("WindowsClient");
    fs::create_dir_all(&windows_client).unwrap();
    let ini = windows_client.join("GameUserSettings.ini");
    fs::write(
        &ini,
        "[/Script/ShooterGame.ShooterGameUserSettings]\r\n\
FullscreenMode=1\r\n\
bShouldLetterbox=True\r\n\
bLastConfirmedShouldLetterbox=True\r\n",
    )
    .unwrap();
    let reasserted_files = Cell::new(0);

    reassert_monitor_auto_config_after_exit(&root, GameRegion::Intl, 1, true, &|event| {
        if let MonitorDisableAutoEvent::ConfigReasserted { files } = event {
            reasserted_files.set(files);
        }
    })
    .unwrap();

    let repaired = fs::read_to_string(&ini).unwrap();
    assert!(repaired.contains("bShouldLetterbox=False\r\n"));
    assert!(repaired.contains("bLastConfirmedShouldLetterbox=False\r\n"));
    assert_eq!(reasserted_files.get(), 1);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn process_region_selects_config_without_ui_binding() {
    let cfg = MonitorDisableAutoConfig {
        config_root_cn: PathBuf::from("stale-cn-selection"),
        config_root_intl: PathBuf::from("local-intl-config"),
        target_mode_id: "target".to_string(),
        guide_delay: Duration::from_secs(1),
        poll_interval: Duration::from_millis(250),
        modify_cfg: true,
        window_mode: 1,
        fill: true,
    };
    let process = ValorantProcess {
        pid: 10,
        exe: None,
        live_root: None,
        region: Some(GameRegion::Cn),
        region_detection: RegionDetection::default(),
    };
    assert_eq!(
        select_process_config(&cfg, &process),
        SelectedProcessConfig {
            config_root: Some(PathBuf::from("stale-cn-selection")),
            region: Some(GameRegion::Cn),
            detection_detail: "没有获得路径、父进程、签名或网络连接证据".to_string(),
        }
    );
}

#[test]
fn enable_preparation_accepts_either_ready_region() {
    let root = std::env::temp_dir().join(format!(
        "valstretch-monitor-auto-any-region-{}",
        transaction_id()
    ));
    let windows_client = root.join("WindowsClient");
    fs::create_dir_all(&windows_client).unwrap();
    fs::write(
        windows_client.join("GameUserSettings.ini"),
        "[/Script/ShooterGame.ShooterGameUserSettings]\n\
FullscreenMode=1\n\
bShouldLetterbox=False\n\
bLastConfirmedShouldLetterbox=False\n",
    )
    .unwrap();
    let cfg = MonitorDisableAutoConfig {
        config_root_cn: PathBuf::new(),
        config_root_intl: root.clone(),
        target_mode_id: "target".to_string(),
        guide_delay: Duration::from_secs(1),
        poll_interval: Duration::from_millis(250),
        modify_cfg: true,
        window_mode: 1,
        fill: true,
    };

    let process = ValorantProcess {
        pid: 11,
        exe: None,
        live_root: None,
        region: Some(GameRegion::Intl),
        region_detection: RegionDetection::default(),
    };
    let selected = select_process_config(&cfg, &process);
    assert!(optional_config_warning_with_targets(&selected, cfg.window_mode, cfg.fill).is_none());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn journal_contains_no_valorant_configuration_content() {
    let text = serde_json::to_string_pretty(&sample_journal()).unwrap();
    assert!(!text.contains("GameUserSettings"));
    assert!(!text.contains("letterbox"));
    assert!(!text.contains("ini"));
    assert!(text.contains("original_display_mode"));
    assert!(text.contains("MONITOR-A"));
}

#[test]
fn journal_rejects_missing_source_and_stopped_restore_targets() {
    let mut journal = sample_journal();
    journal.monitors[0].started = false;
    assert!(validate_journal(&journal).is_err());
    let mut encoded = serde_json::to_value(sample_journal()).unwrap();
    encoded.as_object_mut().unwrap().remove("display_source");
    assert!(serde_json::from_value::<MonitorDisableAutoJournal>(encoded).is_err());
}

#[test]
fn incomplete_old_journal_is_preserved_with_explicit_recovery_guidance() {
    let path =
        std::env::temp_dir().join(format!("valstretch-old-journal-{}.json", transaction_id()));
    let mut old = serde_json::to_value(sample_journal()).unwrap();
    old["schema_version"] = serde_json::json!(1);
    old.as_object_mut().unwrap().remove("display_source");
    let bytes = serde_json::to_vec(&old).unwrap();
    fs::write(&path, &bytes).unwrap();
    let error = load_journal_from_path(&path).unwrap_err();
    assert!(format!("{error:#}").contains("不能补齐或迁移旧记录"));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_file(path).unwrap();
}

#[test]
fn automatic_restore_accepts_external_reenable_and_restores_remaining_monitors() {
    let journal = sample_journal();
    let mut ops = FakeOps {
        stopped: HashSet::from(["MONITOR-B".into()]),
        ..Default::default()
    };
    assert!(restore_external_state(&journal, &mut ops).is_empty());
    assert_eq!(
        ops.calls,
        ["enumerate-monitors", "enable:MONITOR-B", "restore-display"]
    );
    assert_eq!(ops.restored_source, Some(journal.display_source));
}

#[cfg(windows)]
#[test]
fn journal_update_waits_for_transient_windows_file_lock() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = std::env::temp_dir().join(format!(
        "valstretch-monitor-auto-journal-lock-{}",
        transaction_id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(JOURNAL_FILE_NAME);
    let mut journal = sample_journal();
    save_journal_to_path(&path, &journal).unwrap();

    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(75));
        drop(lock);
    });

    journal.phase = MonitorAutoTransactionPhase::SwitchingGuideMode;
    save_journal_to_path(&path, &journal).unwrap();
    release.join().unwrap();
    assert_eq!(
        load_journal_from_path(&path).unwrap().unwrap().phase,
        MonitorAutoTransactionPhase::SwitchingGuideMode
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn every_persisted_phase_remains_recoverable() {
    for phase in [
        MonitorAutoTransactionPhase::Prepared,
        MonitorAutoTransactionPhase::WaitingForGameWindow,
        MonitorAutoTransactionPhase::DisablingMonitors,
        MonitorAutoTransactionPhase::MonitorsDisabled,
        MonitorAutoTransactionPhase::SwitchingGuideMode,
        MonitorAutoTransactionPhase::WaitingForGuideWindow,
        MonitorAutoTransactionPhase::GuideModeApplied,
        MonitorAutoTransactionPhase::WaitingForGuideDelay,
        MonitorAutoTransactionPhase::SwitchingTargetMode,
        MonitorAutoTransactionPhase::Active,
        MonitorAutoTransactionPhase::Restoring,
    ] {
        let mut journal = sample_journal();
        journal.phase = phase;
        let decoded: MonitorDisableAutoJournal =
            serde_json::from_str(&serde_json::to_string(&journal).unwrap()).unwrap();
        validate_journal(&decoded).unwrap();
        let mut ops = FakeOps {
            stopped: ["MONITOR-A".to_string(), "MONITOR-B".to_string()]
                .into_iter()
                .collect(),
            ..FakeOps::default()
        };
        assert!(restore_external_state(&decoded, &mut ops).is_empty());
    }
}

#[test]
fn journal_rejects_unknown_fields() {
    let mut value = serde_json::to_value(sample_journal()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("ini_snapshot".to_string(), serde_json::json!("forbidden"));
    assert!(serde_json::from_value::<MonitorDisableAutoJournal>(value).is_err());
}
