//! 只读显示身份探针，输出当前活动显示路径的 JSON 映射结果。

use anyhow::{bail, Result};

fn main() -> Result<()> {
    let targets = vs::display_target::probe_active_display_targets()?;
    if !targets.iter().any(|target| target.is_primary) {
        bail!("活动显示路径中没有主显示器");
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&targets).expect("DisplayTargetProbe 必须可序列化")
    );
    Ok(())
}
