use super::catalog::{
    append_registered_existing_modes, open_primary_session, resolve_catalog_mode,
    retry_startup_display_probe,
};
use super::provisioning::{
    available_mode_matches_request, ensure_catalog_mode_deletable, partition_creation_requests,
    resolve_delete_mode_outcome, resolve_nvidia_deletion_backend,
    resolve_nvidia_publication_backend, resolve_requests, validate_requests,
};
use super::store::{
    apply_saved_mode_order, load_mode_order_from_path, load_registry_from_path,
    register_reused_modes, save_mode_order_to_path, save_registry_to_path, sort_modes_newest_first,
    unregister_existing_mode, validate_mode_order, validate_registry,
};
use super::types::*;
use super::*;
use crate::custom_resolution::CustomModeBackend;
use crate::display::{self, AvailableDisplayMode};
use crate::display_target::RationalRefreshRate;
use std::fs;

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
fn explicit_registration_records_current_identity_despite_pathless_old_entry() {
    let mode = AvailableDisplayMode {
        width: 1280,
        height: 960,
        bits_per_pixel: 32,
        display_frequency: 180,
    };
    let mut registry = registry_with_existing_mode(mode);
    registry.entries[0].target.monitor_device_path.clear();
    let target = test_registry_target();

    register_reused_modes(&mut registry, &target, &[mode]);

    assert!(registry.entries.iter().any(|entry| entry.target == target));
    let saved = serde_json::to_string(&registry).unwrap();
    let mut reloaded: CustomModeRegistry = serde_json::from_str(&saved).unwrap();
    let repeated = register_reused_modes(&mut reloaded, &target, &[mode]);
    assert_eq!(repeated[0].outcome, CreateModeOutcome::AlreadyRegistered);
    assert_eq!(reloaded, registry);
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

    let (resolved, requires_publication) = resolve_catalog_mode(&catalog, "existing-high").unwrap();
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
fn explicit_add_replaces_pathless_registration_without_duplicates() {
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
    assert_eq!(
        results[0].outcome,
        CreateModeOutcome::ExistingModeRegistered
    );
    assert_eq!(registry.entries.len(), 1);
    assert_eq!(registry.entries[0].target, test_registry_target());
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
fn nvidia_entries_without_backend_metadata_distinguish_owned_legacy_from_external() {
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
    assert_eq!(
        resolve_delete_mode_outcome(true, true),
        DeleteModeOutcome::LegacyNvidiaCatalogDeleted
    );
    assert_eq!(
        resolve_delete_mode_outcome(false, true),
        DeleteModeOutcome::UnknownNvidiaCatalogDeleted
    );
    assert_eq!(
        resolve_delete_mode_outcome(true, false),
        DeleteModeOutcome::DriverCustomModeDeleted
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
