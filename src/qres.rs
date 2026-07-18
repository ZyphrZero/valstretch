//! QRes 命令行参数与显示模式选择逻辑。

use crate::display::{AvailableDisplayMode, DisplayModePersistence};
use anyhow::{bail, Result};

pub const USAGE: &str = r#"QRes Rust - 主显示器模式工具

用法:
  qres --current
  qres --list
  qres --width <像素> --height <像素> [--bits <位>] [--refresh <Hz>] [--persist]
  qres [--bits <位>] [--refresh <Hz>] [--persist]

选项:
  --current          显示主显示器当前模式
  --list             列出驱动发布的全部主显示器模式
  --width <像素>     目标宽度，必须与 --height 同时提供
  --height <像素>    目标高度，必须与 --width 同时提供
  --bits <位>        目标色深；省略时保留当前值
  --refresh <Hz>     目标刷新率；省略时保留当前值
  --persist          将模式写入 Windows 显示设置；默认只动态应用
  --version          显示版本
  -h, --help         显示帮助

数值选项也接受 --width=1440 形式。目标必须精确存在于驱动模式列表中。
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeRequest {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bits_per_pixel: Option<u32>,
    pub display_frequency: Option<u32>,
    pub persistence: DisplayModePersistence,
}

impl ModeRequest {
    pub fn validate(self) -> Result<()> {
        match (self.width, self.height) {
            (Some(_), None) | (None, Some(_)) => {
                bail!("--width 与 --height 必须同时提供，拒绝猜测宽高比")
            }
            _ => {}
        }

        if let Some(width) = self.width {
            validate_range("--width", width, 1, 16_000)?;
        }
        if let Some(height) = self.height {
            validate_range("--height", height, 1, 16_000)?;
        }
        if let Some(bits) = self.bits_per_pixel {
            validate_range("--bits", bits, 1, 128)?;
        }
        if let Some(refresh) = self.display_frequency {
            validate_range("--refresh", refresh, 1, 1_000)?;
        }
        if self.width.is_none()
            && self.height.is_none()
            && self.bits_per_pixel.is_none()
            && self.display_frequency.is_none()
        {
            bail!("没有提供任何目标显示模式字段")
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Current,
    List,
    Set(ModeRequest),
}

pub fn parse_args<I, S>(args: I) -> Result<Command>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args = args
        .into_iter()
        .map(|arg| arg.as_ref().to_string())
        .collect::<Vec<_>>();
    let mut help = false;
    let mut version = false;
    let mut current = false;
    let mut list = false;
    let mut persist = false;
    let mut width = None;
    let mut height = None;
    let mut bits_per_pixel = None;
    let mut display_frequency = None;
    let mut index = 0usize;

    while index < args.len() {
        let raw = args[index].clone();
        let (name, inline_value) = match raw.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (raw.as_str(), None),
        };

        match name {
            "-h" | "--help" => set_flag(&mut help, name, inline_value)?,
            "--version" => set_flag(&mut version, name, inline_value)?,
            "--current" => set_flag(&mut current, name, inline_value)?,
            "--list" => set_flag(&mut list, name, inline_value)?,
            "--persist" => set_flag(&mut persist, name, inline_value)?,
            "--width" => {
                let value = take_value(&args, &mut index, name, inline_value)?;
                set_value(&mut width, parse_number(name, &value)?, name)?;
            }
            "--height" => {
                let value = take_value(&args, &mut index, name, inline_value)?;
                set_value(&mut height, parse_number(name, &value)?, name)?;
            }
            "--bits" => {
                let value = take_value(&args, &mut index, name, inline_value)?;
                set_value(&mut bits_per_pixel, parse_number(name, &value)?, name)?;
            }
            "--refresh" => {
                let value = take_value(&args, &mut index, name, inline_value)?;
                set_value(&mut display_frequency, parse_number(name, &value)?, name)?;
            }
            _ => bail!("未知参数: {raw}"),
        }
        index += 1;
    }

    let has_mode_fields = width.is_some()
        || height.is_some()
        || bits_per_pixel.is_some()
        || display_frequency.is_some();
    let action_count = [help, version, current, list, has_mode_fields]
        .into_iter()
        .filter(|selected| *selected)
        .count();

    if action_count == 0 {
        if persist {
            bail!("--persist 只能与目标显示模式字段一起使用");
        }
        return Ok(Command::Help);
    }
    if action_count > 1 {
        bail!("--help、--version、--current、--list 与模式切换参数互斥");
    }
    if persist && !has_mode_fields {
        bail!("--persist 只能与目标显示模式字段一起使用");
    }
    if help {
        return Ok(Command::Help);
    }
    if version {
        return Ok(Command::Version);
    }
    if current {
        return Ok(Command::Current);
    }
    if list {
        return Ok(Command::List);
    }

    let request = ModeRequest {
        width,
        height,
        bits_per_pixel,
        display_frequency,
        persistence: if persist {
            DisplayModePersistence::Registry
        } else {
            DisplayModePersistence::Dynamic
        },
    };
    request.validate()?;
    Ok(Command::Set(request))
}

pub fn resolve_mode(
    request: ModeRequest,
    current: AvailableDisplayMode,
    available: &[AvailableDisplayMode],
) -> Result<AvailableDisplayMode> {
    request.validate()?;
    validate_current_mode(current)?;

    let target = AvailableDisplayMode {
        width: request.width.unwrap_or(current.width),
        height: request.height.unwrap_or(current.height),
        bits_per_pixel: request.bits_per_pixel.unwrap_or(current.bits_per_pixel),
        display_frequency: request
            .display_frequency
            .unwrap_or(current.display_frequency),
    };

    if available.contains(&target) {
        Ok(target)
    } else {
        bail!(
            "驱动未发布精确显示模式 {}x{} {}bpp @{}Hz；请先使用 --list 查看可用模式",
            target.width,
            target.height,
            target.bits_per_pixel,
            target.display_frequency
        )
    }
}

pub fn format_mode(mode: AvailableDisplayMode) -> String {
    format!(
        "{}x{} {}bpp @{}Hz",
        mode.width, mode.height, mode.bits_per_pixel, mode.display_frequency
    )
}

fn set_flag(slot: &mut bool, name: &str, inline_value: Option<&str>) -> Result<()> {
    if inline_value.is_some() {
        bail!("{name} 不接受值");
    }
    if *slot {
        bail!("参数重复: {name}");
    }
    *slot = true;
    Ok(())
}

fn take_value(
    args: &[String],
    index: &mut usize,
    name: &str,
    inline_value: Option<&str>,
) -> Result<String> {
    if let Some(value) = inline_value {
        if value.is_empty() {
            bail!("{name} 缺少值");
        }
        return Ok(value.to_string());
    }

    *index = index.checked_add(1).expect("参数索引不可能溢出");
    let value = args
        .get(*index)
        .ok_or_else(|| anyhow::anyhow!("{name} 缺少值"))?;
    if value.starts_with('-') {
        bail!("{name} 缺少值，遇到参数 {value}");
    }
    Ok(value.clone())
}

fn parse_number(name: &str, value: &str) -> Result<u32> {
    value
        .parse::<u32>()
        .map_err(|_| anyhow::anyhow!("{name} 必须是无符号十进制整数，实际为 {value:?}"))
}

fn set_value(slot: &mut Option<u32>, value: u32, name: &str) -> Result<()> {
    if slot.replace(value).is_some() {
        bail!("参数重复: {name}");
    }
    Ok(())
}

fn validate_range(name: &str, value: u32, minimum: u32, maximum: u32) -> Result<()> {
    if !(minimum..=maximum).contains(&value) {
        bail!("{name} 超出范围 {minimum}..={maximum}: {value}");
    }
    Ok(())
}

fn validate_current_mode(mode: AvailableDisplayMode) -> Result<()> {
    if mode.width == 0
        || mode.height == 0
        || mode.bits_per_pixel == 0
        || mode.display_frequency == 0
    {
        bail!("系统返回的当前显示模式无效: {mode:?}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURRENT: AvailableDisplayMode = AvailableDisplayMode {
        width: 1920,
        height: 1080,
        bits_per_pixel: 32,
        display_frequency: 144,
    };

    #[test]
    fn no_arguments_show_help() {
        assert_eq!(parse_args::<[&str; 0], _>([]).unwrap(), Command::Help);
    }

    #[test]
    fn parses_mode_fields_in_any_order() {
        assert_eq!(
            parse_args([
                "--persist",
                "--refresh=240",
                "--height",
                "1080",
                "--width=1440",
                "--bits",
                "32",
            ])
            .unwrap(),
            Command::Set(ModeRequest {
                width: Some(1440),
                height: Some(1080),
                bits_per_pixel: Some(32),
                display_frequency: Some(240),
                persistence: DisplayModePersistence::Registry,
            })
        );
    }

    #[test]
    fn dynamic_mode_is_the_default() {
        assert_eq!(
            parse_args(["--refresh", "120"]).unwrap(),
            Command::Set(ModeRequest {
                width: None,
                height: None,
                bits_per_pixel: None,
                display_frequency: Some(120),
                persistence: DisplayModePersistence::Dynamic,
            })
        );
    }

    #[test]
    fn rejects_a_missing_dimension_instead_of_guessing_four_by_three() {
        let error = parse_args(["--width", "1440"]).unwrap_err().to_string();
        assert!(error.contains("必须同时提供"));
    }

    #[test]
    fn rejects_duplicate_and_conflicting_options() {
        assert!(
            parse_args(["--width=1440", "--width=1280", "--height=1080"])
                .unwrap_err()
                .to_string()
                .contains("重复")
        );
        assert!(parse_args(["--current", "--list"])
            .unwrap_err()
            .to_string()
            .contains("互斥"));
        assert!(parse_args(["--current", "--persist"])
            .unwrap_err()
            .to_string()
            .contains("只能"));
    }

    #[test]
    fn rejects_invalid_numeric_values_and_ranges() {
        assert!(parse_args(["--refresh", "-1"]).is_err());
        assert!(parse_args(["--refresh", "0"]).is_err());
        assert!(parse_args(["--bits", "129"]).is_err());
        assert!(parse_args(["--width", "16001", "--height", "1080"]).is_err());
    }

    #[test]
    fn omitted_fields_are_taken_from_the_current_mode() {
        let request = ModeRequest {
            width: Some(1440),
            height: Some(1080),
            bits_per_pixel: None,
            display_frequency: None,
            persistence: DisplayModePersistence::Dynamic,
        };
        let target = AvailableDisplayMode {
            width: 1440,
            height: 1080,
            ..CURRENT
        };

        assert_eq!(
            resolve_mode(request, CURRENT, &[CURRENT, target]).unwrap(),
            target
        );
    }

    #[test]
    fn resolution_requires_an_exact_driver_mode() {
        let request = ModeRequest {
            width: Some(1440),
            height: Some(1080),
            bits_per_pixel: None,
            display_frequency: Some(240),
            persistence: DisplayModePersistence::Dynamic,
        };

        let error = resolve_mode(request, CURRENT, &[CURRENT])
            .unwrap_err()
            .to_string();
        assert!(error.contains("未发布精确显示模式"));
        assert!(error.contains("1440x1080 32bpp @240Hz"));
    }
}
