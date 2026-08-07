use vs::settings::Settings;

/// 启动阶段与持久化设置的唯一所有者。
///
/// Slint 回调仍通过 `current_settings` 生成下一份严格 schema 设置；控制器只持有本次
/// 运行的启动快照，避免 UI 线程和后台监控线程共享可变 `Settings`。
pub(crate) struct AppController {
    pub(crate) settings: Settings,
}

impl AppController {
    pub(crate) fn new(settings: Settings) -> Self {
        Self { settings }
    }
}
