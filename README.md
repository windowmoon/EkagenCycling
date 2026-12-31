# Ekagen Cycling

Ekagen Cycling (いいかげんサイクリング) is a desktop application for indoor
cycling. Give it a GPX or TCX route and ride that route through a 3D world,
with your smart trainer's resistance following the gradient.

The world is generated procedurally from OpenStreetMap data and elevation
data. It does not try to reproduce reality. The shape of the road, the
gradient, and the mix of town, farmland and forest follow the real route;
individual buildings do not. *Ekagen* (いいかげん) means "rough and ready",
which is the idea.

> **Status: early development.** The application can load a route and move
> along it with power set from the keyboard, shown as text. There is no 3D
> world yet, and trainers are not supported yet.

## Planned features

- Routes from GPX and TCX files, anywhere OpenStreetMap has data
- Smart trainers, power meters, cadence sensors and heart rate monitors over
  Bluetooth Low Energy (FTMS)
- Ride logs as FIT and TCX files, for manual upload to services such as
  Garmin Connect
- Windows 11, macOS 26 and Ubuntu 26.04

The full specification is in [`ekagencycling.md`](ekagencycling.md)
(Japanese).

## Trying a development build

Every push builds the application for all three operating systems. Download
the archive for your system from the *Artifacts* section of a run of the
[CI workflow](https://github.com/windowmoon/EkagenCycling/actions/workflows/ci.yml).

Started without arguments, the application shows a diagnostic screen: a
rotating cube and a few lines of text with the build, the GPU in use, the
frame rate, whether Bluetooth is usable, and the location of the log file.
If something goes wrong, the log file is what to attach to a bug report.

To try a ride, start it from a terminal with a GPX or TCX file:

```sh
ekagencycling --simulated-input path/to/route.gpx
```

The bottom of the window then shows the distance, speed, gradient,
elevation, climbing and time. Set the power with the arrow keys (Up/Down
changes it by 10 W, Right/Left by 50 W, and `0` stops pedalling).

### Windows

Unzip the archive and run `ekagencycling.exe`.

The application is not code-signed, so Windows shows a SmartScreen warning the
first time. Choose **More info**, then **Run anyway**.

### macOS (Apple silicon)

Open the disk image and drag **Ekagen Cycling** to your Applications folder.

The application is not notarized by Apple, so macOS refuses to open it the
first time:

1. Open the application. macOS says it cannot be opened. Close the message.
2. Open **System Settings**, then **Privacy & Security**.
3. Scroll down to the message about Ekagen Cycling and choose **Open Anyway**.

macOS asks for permission to use Bluetooth. Allow it; the application needs
Bluetooth to talk to your trainer and sensors.

### Ubuntu

Extract the archive and run `./ekagencycling` from the extracted folder.

A GPU with Vulkan support and its driver are required.

## Where files are kept

| OS      | Location                                      |
|---------|-----------------------------------------------|
| Windows | `%LOCALAPPDATA%\EkagenCycling`                |
| macOS   | `~/Library/Application Support/EkagenCycling` |
| Linux   | `~/.local/share/EkagenCycling`                |

Log files are in the `logs` folder there. `ekagencycling.log` is the current
run and `ekagencycling.previous.log` is the run before it.

## Building from source

Install [Rust](https://www.rust-lang.org/tools/install). The toolchain
version is pinned in `rust-toolchain.toml` and is installed automatically.

On Ubuntu, install the system packages Bevy and btleplug need:

```sh
sudo apt-get install g++ pkg-config libx11-dev libasound2-dev libudev-dev \
    libxkbcommon-x11-0 libwayland-dev libxkbcommon-dev libdbus-1-dev
```

Then:

```sh
cargo run                 # build and run
cargo test --workspace    # run the tests
```

The checks CI runs on every push:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
```

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Third-party material keeps its own license; see
[`docs/CREDITS.md`](docs/CREDITS.md).

### Contribution

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in the work by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
