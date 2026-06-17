fn main() {
    slint_build::compile("ui/app-window.slint").expect("Slint 界面编译失败");

    // 把 assets/logo/valorant.ico 作为应用图标（资源 ID 1）嵌入 exe：资源管理器 /
    // 任务栏进程图标用它，运行期 set_window_icon() 也以资源 ID 1 经 WM_SETICON 应用到窗口。
    // 仅 MSVC 目标编译资源（gnu 目标无 rc.exe，且 README 的交叉 check 走 gnu，跳过以免破坏 check）。
    if cfg!(target_os = "windows") && cfg!(target_env = "msvc") {
        embed_resource::compile("icon.rc", embed_resource::NONE);
    }
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=assets/logo/valorant.ico");
}
