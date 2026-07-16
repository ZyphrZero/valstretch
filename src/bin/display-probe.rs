//! 禁用监视器路线的只读显示身份探针。

use anyhow::{bail, Result};

fn main() -> Result<()> {
    let targets = vs::display_target::probe_active_display_targets()?;
    if !targets.iter().any(|target| target.is_primary) {
        bail!("活动显示路径中没有主显示器，拒绝输出不可用于新路线的探针结果");
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&targets).expect("DisplayTargetProbe 必须可序列化")
    );
    Ok(())
}
