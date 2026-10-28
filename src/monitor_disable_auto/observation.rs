//! Low-cost active-state observations. Never retries a display mutation.

use super::MonitorDisableAutoEvent;
use crate::{diagnostics, display, driver_modes::ResolvedDriverMode, process};
use serde::Serialize;
use std::time::{Duration, Instant};

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Sample {
    desktop: Result<display::DisplayModeSnapshot, String>,
    game_window: Result<Option<process::ProcessWindowState>, String>,
    foreground_pid: Option<u32>,
}

impl Sample {
    fn matches(&self, target: &ResolvedDriverMode) -> bool {
        self.desktop.as_ref().is_ok_and(|desktop| {
            desktop
                .gdi_device_name
                .eq_ignore_ascii_case(&target.gdi_device_name)
                && target.display_mode.matches_applied_target(desktop)
        })
    }
}

#[derive(Debug)]
pub(super) struct ActiveObservation {
    target: ResolvedDriverMode,
    next_sample: Instant,
    last_recorded: Instant,
    previous: Option<Sample>,
    matches_target: bool,
}

impl ActiveObservation {
    pub(super) fn new(target: ResolvedDriverMode) -> Self {
        let now = Instant::now();
        Self {
            target,
            next_sample: now,
            last_recorded: now,
            previous: None,
            matches_target: true,
        }
    }

    pub(super) fn poll(&mut self, pid: u32, transaction: &str) -> Option<MonitorDisableAutoEvent> {
        let now = Instant::now();
        if now < self.next_sample {
            return None;
        }
        self.next_sample = now + SAMPLE_INTERVAL;
        let started = Instant::now();
        let sample = Sample {
            desktop: display::get_display_mode(&self.target.gdi_device_name)
                .map_err(|error| format!("{error:#}")),
            game_window: process::observe_process_window(pid).map_err(|error| format!("{error:#}")),
            foreground_pid: process::foreground_process_id(),
        };
        let matches_target = sample.matches(&self.target);
        let changed = self.previous.as_ref() != Some(&sample);
        if changed || now.duration_since(self.last_recorded) >= HEARTBEAT_INTERVAL {
            let _scope = diagnostics::transaction(transaction);
            diagnostics::record(
                "auto_active_observation",
                serde_json::json!({
                    "game_pid":pid, "target":self.target, "sample":sample,
                    "matches_target":matches_target, "changed":changed,
                    "duration_ms":started.elapsed().as_millis(), "atomic":false,
                }),
            );
            self.last_recorded = now;
        }
        if self.matches_target && !matches_target {
            let _scope = diagnostics::transaction(transaction);
            diagnostics::display_checkpoint("active_target_mismatch", &self.target.gdi_device_name);
        }
        let display_changed = self
            .previous
            .as_ref()
            .is_some_and(|previous| previous.desktop != sample.desktop);
        let event = (matches_target != self.matches_target || display_changed).then(|| {
            let actual = match &sample.desktop {
                Ok(mode) => format!("{}x{}@{}Hz / {}bpp", mode.width, mode.height, mode.display_frequency, mode.bits_per_pixel),
                Err(error) => format!("读取失败：{error}"),
            };
            let guidance = if matches_target {
                "当前桌面已重新符合目标模式。"
            } else {
                "当前显示状态与目标不一致，尚不能确定触发原因。请切回游戏确认画面；若持续异常，请正常退出游戏完成恢复，导出诊断报告后重新开启自动模式重试。"
            };
            MonitorDisableAutoEvent::DisplayObserved {
                matches_target,
                desktop: sample.desktop.as_ref().ok().cloned(),
                detail: format!("VALORANT PID {pid}，显示源 {}：目标 {}x{}@{}Hz / {}bpp，当前 {actual}，前台 PID {:?}。{guidance}",
                    self.target.gdi_device_name, self.target.display_mode.width, self.target.display_mode.height,
                    self.target.display_mode.display_frequency, self.target.display_mode.bits_per_pixel, sample.foreground_pid),
            }
        });
        self.matches_target = matches_target;
        self.previous = Some(sample);
        event
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_reversion_and_probe_errors_are_never_reported_as_target_mode() {
        let journal = super::super::tests::sample_journal();
        let mut desktop = journal.original_display_mode;
        let target = journal.target_mode;
        let mut sample = Sample {
            desktop: Ok(desktop.clone()),
            game_window: Ok(None),
            foreground_pid: None,
        };
        assert!(!sample.matches(&target));
        desktop.width = target.display_mode.width;
        desktop.height = target.display_mode.height;
        sample.desktop = Ok(desktop.clone());
        assert!(sample.matches(&target));
        // Switching focus alone does not prove a display failure.
        sample.foreground_pid = Some(42);
        assert!(sample.matches(&target));
        desktop.gdi_device_name = "different-display".into();
        sample.desktop = Ok(desktop);
        assert!(!sample.matches(&target));
        sample.desktop = Err("unavailable".into());
        assert!(!sample.matches(&target));
    }
}
