// SPDX-License-Identifier: GPL-2.0-only
//! CLI argument parser for `everlive-hub`, matching `everlive_viewer.py`
//! startup flags (`--card`, `--pci`, `--headless`, `--tray`, `--minimized`,
//! `-f`/`--fullscreen`, `--popout`, `-h`/`--help`, `-V`/`--version`).

/// Parsed startup options forwarded into `HubApp::new`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    pub card: Option<String>,
    pub pci: Option<String>,
    pub headless: bool,
    pub tray: bool,
    pub fullscreen: bool,
    pub popout: bool,
    pub multi: bool,
}

/// Top-level result of parsing CLI flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliAction {
    Run(LaunchArgs),
    Help,
    Version,
}

pub fn help_text() -> &'static str {
    concat!(
        "Usage: everlive-hub [OPTIONS]\n\n",
        "Options:\n",
        "  --card <model>        Select capture card by model slug (e.g. gc573, gc570d)\n",
        "  --pci <bdf>           Select capture card by PCI address (e.g. 0000:0a:00.0)\n",
        "  --headless            Start with Studio / headless mode selected\n",
        "  --tray, --minimized   Start minimized to the Linux system tray\n",
        "  -f, --fullscreen      Start in Cinema Fullscreen\n",
        "  --popout              Start with embedded video popped out into its own window\n",
        "  --all, --multi        Start in Multi-Card / Multiview mode\n",
        "  -h, --help            Print this help message and exit\n",
        "  -V, --version         Print version information and exit\n",
    )
}

pub fn version_text() -> String {
    format!("everlive-hub {}", env!("CARGO_PKG_VERSION"))
}

pub fn parse_args<I, S>(args: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = LaunchArgs::default();
    let mut it = args.into_iter();
    let _prog = it.next();
    while let Some(raw) = it.next() {
        let arg = raw.as_ref();
        match arg {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "--headless" => out.headless = true,
            "--tray" | "--minimized" => out.tray = true,
            "-f" | "--fullscreen" => out.fullscreen = true,
            "--popout" => out.popout = true,
            "--all" | "--multi" => out.multi = true,
            "--card" => {
                let val = it
                    .next()
                    .ok_or_else(|| "missing value for --card".to_string())?;
                out.card = Some(val.as_ref().to_string());
            }
            "--pci" => {
                let val = it
                    .next()
                    .ok_or_else(|| "missing value for --pci".to_string())?;
                out.pci = Some(val.as_ref().to_string());
            }
            _ if arg.starts_with("--card=") => {
                let val = &arg["--card=".len()..];
                if val.is_empty() {
                    return Err("missing value for --card".to_string());
                }
                out.card = Some(val.to_string());
            }
            _ if arg.starts_with("--pci=") => {
                let val = &arg["--pci=".len()..];
                if val.is_empty() {
                    return Err("missing value for --pci".to_string());
                }
                out.pci = Some(val.to_string());
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok(CliAction::Run(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_supported_flags() {
        let act = parse_args([
            "everlive-hub",
            "--card",
            "gc573",
            "--pci=0000:0a:00.0",
            "--headless",
            "--minimized",
            "-f",
            "--popout",
        ])
        .unwrap();
        assert_eq!(
            act,
            CliAction::Run(LaunchArgs {
                card: Some("gc573".into()),
                pci: Some("0000:0a:00.0".into()),
                headless: true,
                tray: true,
                fullscreen: true,
                popout: true,
                multi: false,
            })
        );
    }

    #[test]
    fn handles_help_version_and_errors() {
        assert_eq!(
            parse_args(["everlive-hub", "--help"]).unwrap(),
            CliAction::Help
        );
        assert_eq!(
            parse_args(["everlive-hub", "-V"]).unwrap(),
            CliAction::Version
        );
        assert!(parse_args(["everlive-hub", "--card"]).is_err());
        assert!(parse_args(["everlive-hub", "--pci="]).is_err());
        assert!(parse_args(["everlive-hub", "--bogus"]).is_err());
    }
}
