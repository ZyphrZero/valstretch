use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};

use vs::monitor::Monitor;
use vs::monitor_disable_auto::MonitorDisableAuto;
use vs::monitor_disable_route::ActiveMonitorDisableRoute;

pub(crate) enum AutoMonitorHandle {
    Config(Monitor),
    MonitorDisabled(MonitorDisableAuto),
}

impl AutoMonitorHandle {
    pub(crate) fn stop(&mut self) {
        match self {
            Self::Config(monitor) => monitor.stop(),
            Self::MonitorDisabled(monitor) => monitor.stop(),
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        match self {
            Self::Config(_) => false,
            Self::MonitorDisabled(monitor) => monitor.is_finished(),
        }
    }
}

pub(crate) type ManualMonitorSlot = Arc<Mutex<Option<ActiveMonitorDisableRoute>>>;

pub(crate) fn lock_manual_monitor_slot(
    slot: &ManualMonitorSlot,
) -> MutexGuard<'_, Option<ActiveMonitorDisableRoute>> {
    slot.lock()
        .expect("手动 Monitor 事务锁损坏（持锁线程 panic）")
}

/// 运行时持有所有后台 Monitor 槽位；主窗口销毁前由该所有者统一停止它们。
pub(crate) struct AppRuntime {
    pub(crate) monitor_slot: Rc<RefCell<Option<AutoMonitorHandle>>>,
    pub(crate) monitor_disable_slot: ManualMonitorSlot,
}

impl AppRuntime {
    pub(crate) fn new() -> Self {
        Self {
            monitor_slot: Rc::new(RefCell::new(None)),
            monitor_disable_slot: Arc::new(Mutex::new(None)),
        }
    }
}
