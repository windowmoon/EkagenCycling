//! Command-line arguments.
//!
//! There is no route selection screen or device screen yet, so the route
//! file and the way to ride it are given on the command line.

use std::ffi::OsString;
use std::path::PathBuf;

/// The text printed for `--help`.
pub const USAGE: &str = "\
Usage: ekagencycling [OPTIONS] [ROUTE]

Arguments:
  [ROUTE]  A GPX, TCX or FIT route file to ride

Options:
      --playback <KM/H>     Play the route back at a constant speed, without
                            any device
      --simulated-input     Ride with power set from the keyboard instead of
                            a trainer (for development and testing)
      --offline             Never download anything; use only the data
                            already on this computer
  -h, --help                Print this help
  -V, --version             Print the version

Development options:
      --no-vsync            Do not wait for the display between frames, so
                            that the frame rate shows how fast drawing
                            really is
      --render-stats        Note in the log how long the GPU takes over
                            each render pass and how much it draws
      --start-km <KM>       Start this far along the route
      --screenshot <FILE>   Save a picture of the window to FILE (PNG), then
                            exit
      --screenshot-after <SECONDS>
                            How long to wait before taking the picture
                            [default: 5]
";

/// The slowest and fastest playback speeds, in km/h (spec Q-42).
pub const PLAYBACK_SPEED_RANGE_KMH: (f64, f64) = (1.0, 100.0);

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Start the application.
    Run(Options),
    /// Print the usage text and exit.
    Help,
    /// Print the version and exit.
    Version,
}

/// How the rider moves along the route.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    /// Constant-speed playback at this many km/h.
    Playback { speed_kmh: f64 },
    /// Power, cadence and heart rate from the keyboard.
    SimulatedInput,
}

/// Options for running the application.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Options {
    /// The route file to ride, if one was given.
    pub route: Option<PathBuf>,
    /// How to ride it, if that was given.
    pub mode: Option<Mode>,
    /// Whether downloading is forbidden.
    pub offline: bool,
    /// Whether to draw as fast as possible instead of in step with the
    /// display.
    pub no_vsync: bool,
    /// Whether to measure the render passes and note the results in the
    /// log.
    pub render_stats: bool,
    /// Where along the route to start, in kilometres.
    pub start_km: Option<f64>,
    /// Where to save a picture of the window before exiting.
    pub screenshot: Option<PathBuf>,
    /// How long to wait before taking that picture, in seconds.
    pub screenshot_after_s: Option<f64>,
    /// What was wrong with the command line, if anything. The application
    /// then starts without a ride and shows this.
    pub startup_error: Option<String>,
}

/// Parses the arguments that follow the program name.
///
/// Paths are taken as the operating system gives them, so file names that
/// are not valid Unicode still work.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut options = Options::default();
    let mut only_positional = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy().into_owned();
        if only_positional || !text.starts_with('-') || text.len() == 1 {
            if options.route.is_some() {
                return Err("only one route file can be given".to_owned());
            }
            options.route = Some(PathBuf::from(arg));
            continue;
        }
        // The value that follows an option such as `--playback 30`.
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match text.as_str() {
            "--" => only_positional = true,
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--offline" => options.offline = true,
            "--no-vsync" => options.no_vsync = true,
            "--render-stats" => options.render_stats = true,
            "--simulated-input" => set_mode(&mut options, Mode::SimulatedInput)?,
            "--playback" => {
                let speed_kmh = number("--playback", &value("--playback")?)?;
                let (min, max) = PLAYBACK_SPEED_RANGE_KMH;
                if !(min..=max).contains(&speed_kmh) {
                    return Err(format!("--playback must be between {min} and {max} km/h"));
                }
                set_mode(&mut options, Mode::Playback { speed_kmh })?;
            }
            "--start-km" => {
                let km = number("--start-km", &value("--start-km")?)?;
                if km < 0.0 {
                    return Err("--start-km cannot be negative".to_owned());
                }
                options.start_km = Some(km);
            }
            "--screenshot" => options.screenshot = Some(PathBuf::from(value("--screenshot")?)),
            "--screenshot-after" => {
                let seconds = number("--screenshot-after", &value("--screenshot-after")?)?;
                if seconds < 0.0 {
                    return Err("--screenshot-after cannot be negative".to_owned());
                }
                options.screenshot_after_s = Some(seconds);
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok(Command::Run(options))
}

fn set_mode(options: &mut Options, mode: Mode) -> Result<(), String> {
    if options.mode.is_some() {
        return Err("--playback and --simulated-input cannot be combined".to_owned());
    }
    options.mode = Some(mode);
    Ok(())
}

fn number(name: &str, value: &OsString) -> Result<f64, String> {
    value
        .to_str()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|number| number.is_finite())
        .ok_or_else(|| format!("{name} needs a number, not {value:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    fn options(args: &[&str]) -> Options {
        match parse_strs(args) {
            Ok(Command::Run(options)) => options,
            other => panic!("expected options, got {other:?}"),
        }
    }

    #[test]
    fn no_arguments_runs_without_a_route() {
        assert_eq!(options(&[]), Options::default());
    }

    #[test]
    fn reads_the_route_and_the_flag_in_either_order() {
        let expected = Options {
            route: Some(PathBuf::from("ride.gpx")),
            mode: Some(Mode::SimulatedInput),
            ..Options::default()
        };
        assert_eq!(options(&["--simulated-input", "ride.gpx"]), expected);
        assert_eq!(options(&["ride.gpx", "--simulated-input"]), expected);
    }

    #[test]
    fn reads_the_playback_speed() {
        let parsed = options(&["--playback", "32.5", "ride.gpx"]);
        assert_eq!(parsed.mode, Some(Mode::Playback { speed_kmh: 32.5 }));
        assert_eq!(parsed.route, Some(PathBuf::from("ride.gpx")));
    }

    #[test]
    fn rejects_playback_speeds_out_of_range_or_not_numbers() {
        assert!(parse_strs(&["--playback", "0.5"]).is_err());
        assert!(parse_strs(&["--playback", "101"]).is_err());
        assert!(parse_strs(&["--playback", "fast"]).is_err());
        assert!(parse_strs(&["--playback", "NaN"]).is_err());
        assert!(parse_strs(&["--playback"]).is_err());
    }

    #[test]
    fn the_two_modes_cannot_be_combined() {
        assert!(parse_strs(&["--playback", "30", "--simulated-input"]).is_err());
    }

    #[test]
    fn reads_the_development_options() {
        let parsed = options(&[
            "--offline",
            "--no-vsync",
            "--start-km",
            "12.5",
            "--screenshot",
            "out.png",
            "--screenshot-after",
            "3",
        ]);
        assert!(parsed.offline);
        assert!(parsed.no_vsync);
        assert!(!parsed.render_stats);
        assert!(options(&["--render-stats"]).render_stats);
        assert!(!options(&[]).no_vsync);
        assert_eq!(parsed.start_km, Some(12.5));
        assert_eq!(parsed.screenshot, Some(PathBuf::from("out.png")));
        assert_eq!(parsed.screenshot_after_s, Some(3.0));
        assert!(parse_strs(&["--start-km", "-1"]).is_err());
        assert!(parse_strs(&["--screenshot-after", "-1"]).is_err());
    }

    #[test]
    fn keeps_non_ascii_paths() {
        let parsed = options(&["ルート/朝の周回.gpx"]);
        assert_eq!(parsed.route, Some(PathBuf::from("ルート/朝の周回.gpx")));
    }

    #[test]
    fn a_double_dash_allows_paths_that_start_with_a_dash() {
        let parsed = options(&["--", "-odd-name.gpx"]);
        assert_eq!(parsed.route, Some(PathBuf::from("-odd-name.gpx")));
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
