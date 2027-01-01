# Ekagen Cycling

Ekagen Cycling (いいかげんサイクリング) is a desktop application for indoor
cycling. Give it a GPX, TCX or FIT route and ride that route through a 3D world,
with your smart trainer's resistance following the gradient.

The world is generated procedurally from OpenStreetMap data and elevation
data. It does not try to reproduce reality. The shape of the road, the
gradient, and the mix of town, farmland and forest follow the real route;
individual buildings do not. *Ekagen* (いいかげん) means "rough and ready",
which is the idea.

> **Status: early development.** The application can load a route, draw the
> road, the terrain and the land around it (forests with trees, farmland,
> water), and move along the road at a constant speed or with power set
> from the keyboard. There are no buildings yet, and trainers are not
> supported yet.

## Planned features

- Routes from GPX, TCX and FIT files, anywhere OpenStreetMap has data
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

To look at a route, start the application from a terminal with a GPX, TCX or
FIT file and a speed in km/h:

```sh
ekagencycling --playback 30 path/to/route.gpx
```

The application builds the road and the terrain around it and rides along at
that speed. The arrow keys change the speed and Space pauses. F1, F2 and F3
set how far the terrain is drawn (1, 2 or 3.5 km).

The frame rate shown at the top left is normally capped at your display's
refresh rate. Add `--no-vsync` to remove the cap and see how fast the
drawing really is.

To ride with power instead, set from the keyboard:

```sh
ekagencycling --simulated-input path/to/route.gpx
```

Up/Down changes the power by 10 W, Right/Left by 50 W, and `0` stops
pedalling. The bottom of the window shows the distance, speed, gradient,
elevation, climbing and time.

#### Downloads

The world is built from two kinds of data, downloaded the first time a
route needs them and kept in the data folder described below:

- **Elevation**, for the shape of the terrain: one file of up to about
  15 MB per square degree. Downloaded without asking.
- **Map data**, for forests, fields and water: one file per region, from
  [Geofabrik](https://download.geofabrik.de/). These are large (about
  280 MB for the Tōhoku region of Japan, several gigabytes for some
  countries), so the application shows the size and asks first. Press
  Enter to download or Esc to ride without it.

Nothing is downloaded once the data for a route is there, and nothing is
ever downloaded during a ride. Press Esc to stop a download; a map data
download continues from where it stopped the next time. Start with
`--offline` to forbid downloading altogether. Without elevation the ground
is shaped from the road alone, and without map data it is plain grass.

The only thing sent to the servers is the request for those files. Your
route is not sent anywhere, though the files requested do reveal roughly
which part of the world the route is in.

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

Downloaded elevation data is in the `elevation` folder there, map data in
the `osm` folder, and log files in the `logs` folder. `ekagencycling.log` is the current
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

## Data sources

Map data © [OpenStreetMap](https://www.openstreetmap.org/copyright)
contributors, available under the Open Database License, downloaded as
regional extracts from [Geofabrik](https://download.geofabrik.de/).

Elevation data comes from [Terrain Tiles](https://registry.opendata.aws/terrain-tiles),
which combines data from many agencies. See [`docs/CREDITS.md`](docs/CREDITS.md)
for the attribution.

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
