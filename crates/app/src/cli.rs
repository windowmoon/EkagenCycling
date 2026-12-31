//! Command-line arguments.
//!
//! There is no route selection screen yet, so the route file is given on
//! the command line.

use std::ffi::OsString;
use std::path::PathBuf;

/// The text printed for `--help`.
pub const USAGE: &str = "\
Usage: ekagencycling [OPTIONS] [ROUTE]

Arguments:
  [ROUTE]  A GPX or TCX route file to ride

Options:
      --simulated-input  Ride with power set from the keyboard instead of a
                         trainer (for development and testing)
  -h, --help             Print this help
  -V, --version          Print the version
";

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Start the application.
    Run(Options),
    /// Print the usage text and exit.
    Help,
    /// Print the version and exit.
    Version,
}

/// Options for running the application.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Options {
    /// The route file to ride, if one was given.
    pub route: Option<PathBuf>,
    /// Whether to take power, cadence and heart rate from the keyboard.
    pub simulated_input: bool,
}

/// Parses the arguments that follow the program name.
///
/// Paths are taken as the operating system gives them, so file names that
/// are not valid Unicode still work.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut options = Options::default();
    let mut only_positional = false;
    for arg in args {
        let text = arg.to_string_lossy();
        if !only_positional && text.starts_with('-') && text.len() > 1 {
            match text.as_ref() {
                "--" => only_positional = true,
                "-h" | "--help" => return Ok(Command::Help),
                "-V" | "--version" => return Ok(Command::Version),
                "--simulated-input" => options.simulated_input = true,
                other => return Err(format!("unknown option: {other}")),
            }
        } else if options.route.is_none() {
            options.route = Some(PathBuf::from(arg));
        } else {
            return Err("only one route file can be given".to_owned());
        }
    }
    Ok(Command::Run(options))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn no_arguments_runs_without_a_route() {
        assert_eq!(parse_strs(&[]), Ok(Command::Run(Options::default())));
    }

    #[test]
    fn reads_the_route_and_the_flag_in_either_order() {
        let expected = Command::Run(Options {
            route: Some(PathBuf::from("ride.gpx")),
            simulated_input: true,
        });
        assert_eq!(
            parse_strs(&["--simulated-input", "ride.gpx"]),
            Ok(expected.clone())
        );
        assert_eq!(parse_strs(&["ride.gpx", "--simulated-input"]), Ok(expected));
    }

    #[test]
    fn keeps_non_ascii_paths() {
        let command = parse_strs(&["ルート/朝の周回.gpx"]).expect("valid arguments");
        assert_eq!(
            command,
            Command::Run(Options {
                route: Some(PathBuf::from("ルート/朝の周回.gpx")),
                simulated_input: false,
            })
        );
    }

    #[test]
    fn a_double_dash_allows_paths_that_start_with_a_dash() {
        let command = parse_strs(&["--", "-odd-name.gpx"]).expect("valid arguments");
        assert_eq!(
            command,
            Command::Run(Options {
                route: Some(PathBuf::from("-odd-name.gpx")),
                simulated_input: false,
            })
        );
    }

    #[test]
    fn help_and_version_win() {
        assert_eq!(parse_strs(&["ride.gpx", "--help"]), Ok(Command::Help));
        assert_eq!(parse_strs(&["-V"]), Ok(Command::Version));
    }

    #[test]
    fn rejects_unknown_options_and_extra_routes() {
        assert!(parse_strs(&["--fast"]).is_err());
        assert!(parse_strs(&["a.gpx", "b.gpx"]).is_err());
    }
}
