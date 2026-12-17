//! Command line options.

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Print prediction events (start, cancel, timing, errors) to the console.
    pub log_to_console: bool,
    /// Also print the input and the candidate. They are private text, so this is separate.
    pub log_content: bool,
    /// Print where the Windows side spends its time, for tracking down stalls.
    pub trace_native: bool,
    /// Print how input fields are detected, without sending anything, and exit with Ctrl+C.
    pub diagnose_input: bool,
    /// Use this settings folder instead of `%APPDATA%\Tsuzuki`. For development and tests.
    pub config_dir: Option<PathBuf>,
    /// Use this data folder instead of `%LOCALAPPDATA%\Tsuzuki`. For development and tests.
    pub data_dir: Option<PathBuf>,
    /// Show the overlay and a notification over a fixture window for a few seconds, without
    /// the engine, hooks, or network, and exit. For checking the display by eye.
    pub overlay_demo: bool,
    pub help: bool,
}

pub const USAGE: &str = "usage: tsuzuki [--log-to-console] [--log-content] [--trace-native]
               [--diagnose-input]
               [--config-dir PATH] [--data-dir PATH] [--overlay-demo]";

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .filter(|value| !value.starts_with("--"))
                .map(PathBuf::from)
                .ok_or_else(|| format!("{name} needs a path"))
        };
        match arg.as_str() {
            "--log-to-console" => options.log_to_console = true,
            "--log-content" => options.log_content = true,
            "--trace-native" => options.trace_native = true,
            "--diagnose-input" => options.diagnose_input = true,
            "--overlay-demo" => options.overlay_demo = true,
            "--config-dir" => options.config_dir = Some(value("--config-dir")?),
            "--data-dir" => options.data_dir = Some(value("--data-dir")?),
            "-h" | "--help" => options.help = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(args: &[&str]) -> Result<Options, String> {
        parse(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn parses_flags_and_paths() {
        assert_eq!(parse_all(&[]).unwrap(), Options::default());
        let options = parse_all(&[
            "--log-to-console",
            "--trace-native",
            "--config-dir",
            "C:\\tmp\\config",
        ])
        .unwrap();
        assert!(options.log_to_console && options.trace_native);
        assert!(!options.log_content && !options.diagnose_input);
        assert_eq!(options.config_dir, Some(PathBuf::from("C:\\tmp\\config")));
    }

    #[test]
    fn content_logging_is_a_separate_flag() {
        assert!(!parse_all(&["--log-to-console"]).unwrap().log_content);
        assert!(parse_all(&["--log-content"]).unwrap().log_content);
    }

    #[test]
    fn rejects_unknown_options_and_missing_values() {
        assert!(parse_all(&["--nope"]).is_err());
        assert!(parse_all(&["--config-dir"]).is_err());
        assert!(parse_all(&["--config-dir", "--log-to-console"]).is_err());
        assert!(parse_all(&["--help"]).unwrap().help);
        assert!(parse_all(&["--overlay-demo"]).unwrap().overlay_demo);
        assert!(!parse_all(&[]).unwrap().overlay_demo);
    }
}
