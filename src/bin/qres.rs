//! 主显示器模式命令行工具。

use anyhow::{Context, Result};
use std::process::ExitCode;
use vs::display::{self, DisplayModeApplyResult, DisplayModePersistence};
use vs::qres::{self, Command};

fn main() -> ExitCode {
    let args = match unicode_args() {
        Ok(args) => args,
        Err(error) => return argument_error(error),
    };
    let command = match qres::parse_args(args) {
        Ok(command) => command,
        Err(error) => return argument_error(error),
    };

    match execute(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("错误: {error:#}");
            ExitCode::from(1)
        }
    }
}

fn unicode_args() -> Result<Vec<String>> {
    std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| anyhow::anyhow!("命令行包含无法表示为 Unicode 的参数"))
        })
        .collect()
}

fn argument_error(error: anyhow::Error) -> ExitCode {
    eprintln!("参数错误: {error:#}\n\n{}", qres::USAGE);
    ExitCode::from(2)
}

fn execute(command: Command) -> Result<()> {
    match command {
        Command::Help => print!("{}", qres::USAGE),
        Command::Version => println!("qres {}", env!("CARGO_PKG_VERSION")),
        Command::Current => {
            let current =
                display::get_primary_display_mode().context("读取主显示器当前模式失败")?;
            println!("{}", qres::format_mode(current));
        }
        Command::List => {
            let current =
                display::get_primary_display_mode().context("读取主显示器当前模式失败")?;
            let modes =
                display::enumerate_primary_display_modes().context("枚举主显示器模式失败")?;
            for mode in modes {
                let marker = if mode == current { " *" } else { "" };
                println!("{}{}", qres::format_mode(mode), marker);
            }
        }
        Command::Set(request) => {
            let current =
                display::get_primary_display_mode().context("读取主显示器当前模式失败")?;
            let modes =
                display::enumerate_primary_display_modes().context("枚举主显示器模式失败")?;
            let target = qres::resolve_mode(request, current, &modes)?;

            if target == current && request.persistence == DisplayModePersistence::Dynamic {
                println!("当前已经是 {}", qres::format_mode(current));
                return Ok(());
            }

            let result = display::set_primary_display_mode(target, request.persistence)
                .context("应用主显示器模式失败")?;
            let actual = match result {
                DisplayModeApplyResult::Applied(actual) => actual,
                DisplayModeApplyResult::RestartRequired(requested) => {
                    anyhow::bail!(
                        "Windows 已将 {} 写入显示设置，但当前无法立即应用；需要重启 Windows 后生效",
                        qres::format_mode(requested)
                    )
                }
            };
            let policy = match request.persistence {
                DisplayModePersistence::Dynamic => "动态应用",
                DisplayModePersistence::Registry => "已写入 Windows 显示设置",
            };
            println!("已切换到 {}（{}）", qres::format_mode(actual), policy);
        }
    }
    Ok(())
}
