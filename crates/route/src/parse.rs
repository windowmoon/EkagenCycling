//! Reading GPX and TCX files into raw points, and telling the formats
//! apart. FIT files are read in `fit`.

use ekagen_geo::LatLon;
use roxmltree::{Document, Node};

use crate::RouteError;

/// The file formats that can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteFormat {
    Gpx,
    Tcx,
    Fit,
}

/// One point as given by the route file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawPoint {
    pub position: LatLon,
    /// Elevation in metres, if the file has one for this point.
    pub elevation_m: Option<f64>,
}

/// The contents of a route file, before normalization.
#[derive(Debug, Clone, PartialEq)]
pub struct RawRoute {
    pub format: RouteFormat,
    /// The route's name, if the file has one.
    pub name: Option<String>,
    /// The points in riding order.
    pub points: Vec<RawPoint>,
    /// Whether the elevations were filled in from terrain data because the
    /// file had none. Set by [`RawRoute::fill_elevation_from`].
    pub elevation_from_terrain: bool,
}

impl RawRoute {
    /// Whether any point has an elevation.
    pub fn has_elevation(&self) -> bool {
        self.points.iter().any(|point| point.elevation_m.is_some())
    }

    /// For a route file without any elevation: takes the elevation of each
    /// point from `terrain` instead. Does nothing if the file has
    /// elevations, or if `terrain` has no data for any point. Returns
    /// whether elevations were filled in.
    ///
    /// Terrain data is a poor source for the height of a road (spec 4.3),
    /// so routes filled in this way are smoothed much more strongly when
    /// they are normalized.
    pub fn fill_elevation_from(&mut self, terrain: impl Fn(LatLon) -> Option<f64>) -> bool {
        if self.has_elevation() {
            return false;
        }
        for point in &mut self.points {
            point.elevation_m = terrain(point.position);
        }
        self.elevation_from_terrain = self.has_elevation();
        self.elevation_from_terrain
    }
}

/// Parses the contents of a route file: GPX, TCX or FIT. The format is
/// told from the contents.
pub fn parse_bytes(bytes: &[u8]) -> Result<RawRoute, RouteError> {
    if crate::fit::is_fit(bytes) {
        crate::fit::parse_fit(bytes)
    } else {
        parse(&String::from_utf8_lossy(bytes))
    }
}

/// Parses the text of a GPX or TCX file.
///
/// Elements are matched by their local name, so files work whichever
/// version of the schema (and whichever namespace) they declare. Points
/// with a missing or unusable position are skipped.
pub fn parse(text: &str) -> Result<RawRoute, RouteError> {
    let document = Document::parse(text).map_err(|error| RouteError::Xml(error.to_string()))?;
    let root = document.root_element();
    let route = match root.tag_name().name() {
        "gpx" => parse_gpx(root),
        "TrainingCenterDatabase" => parse_tcx(root),
        other => {
            return Err(RouteError::UnknownFormat {
                root: other.to_owned(),
            });
        }
    };
    if route.points.is_empty() {
        return Err(RouteError::NoPoints);
    }
    Ok(route)
}

/// GPX: uses the tracks (`trk`) if there are any, otherwise the routes
/// (`rte`). All segments of all tracks are joined in file order.
fn parse_gpx(root: Node<'_, '_>) -> RawRoute {
    let point = |node: Node<'_, '_>| -> Option<RawPoint> {
        let lat = node.attribute("lat")?.trim().parse().ok()?;
        let lon = node.attribute("lon")?.trim().parse().ok()?;
        Some(RawPoint {
            position: LatLon::new(lat, lon).ok()?,
            elevation_m: child_number(node, "ele"),
        })
    };

    let tracks: Vec<_> = children(root, "trk").collect();
    let mut points: Vec<RawPoint> = tracks
        .iter()
        .flat_map(|track| children(*track, "trkseg"))
        .flat_map(|segment| children(segment, "trkpt"))
        .filter_map(point)
        .collect();
    let mut name = tracks.iter().find_map(|track| child_text(*track, "name"));

    if points.is_empty() {
        let routes: Vec<_> = children(root, "rte").collect();
        points = routes
            .iter()
            .flat_map(|route| children(*route, "rtept"))
            .filter_map(point)
            .collect();
        name = routes.iter().find_map(|route| child_text(*route, "name"));
    }

    let metadata_name = children(root, "metadata")
        .next()
        .and_then(|metadata| child_text(metadata, "name"));

    RawRoute {
        format: RouteFormat::Gpx,
        name: name.or(metadata_name),
        points,
        elevation_from_terrain: false,
    }
}

/// TCX: uses the courses if they have any points, otherwise the
/// activities. Trackpoints without a position (which devices write while
/// they have no GPS fix) are skipped.
fn parse_tcx(root: Node<'_, '_>) -> RawRoute {
    let point = |node: Node<'_, '_>| -> Option<RawPoint> {
        let position = children(node, "Position").next()?;
        let lat = child_number(position, "LatitudeDegrees")?;
        let lon = child_number(position, "LongitudeDegrees")?;
        Some(RawPoint {
            position: LatLon::new(lat, lon).ok()?,
            elevation_m: child_number(node, "AltitudeMeters"),
        })
    };
    let track_points = |parent: Node<'_, '_>| -> Vec<RawPoint> {
        children(parent, "Track")
            .flat_map(|track| children(track, "Trackpoint"))
            .filter_map(point)
            .collect()
    };

    let courses: Vec<_> = children(root, "Courses")
        .flat_map(|courses| children(courses, "Course"))
        .collect();
    let mut points: Vec<RawPoint> = courses
        .iter()
        .flat_map(|course| track_points(*course))
        .collect();
    let mut name = courses
        .iter()
        .find_map(|course| child_text(*course, "Name"));

    if points.is_empty() {
        points = children(root, "Activities")
            .flat_map(|activities| children(activities, "Activity"))
            .flat_map(|activity| children(activity, "Lap"))
            .flat_map(track_points)
            .collect();
        name = None;
    }

    RawRoute {
        format: RouteFormat::Tcx,
        name,
        points,
        elevation_from_terrain: false,
    }
}

/// The child elements of `node` with the given local name.
fn children<'a, 'input>(
    node: Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

/// The trimmed text of the first child element with the given name, if it
/// is not empty.
fn child_text(node: Node<'_, '_>, name: &'static str) -> Option<String> {
    let text = children(node, name).next()?.text()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The first child element with the given name, read as a finite number.
fn child_number(node: Node<'_, '_>, name: &'static str) -> Option<f64> {
    let value: f64 = children(node, name).next()?.text()?.trim().parse().ok()?;
    value.is_finite().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gpx_tracks_across_segments() {
        let raw = parse(
            r#"<?xml version="1.0"?>
            <gpx xmlns="http://www.topografix.com/GPX/1/1" version="1.1">
              <metadata><name>From metadata</name></metadata>
              <trk>
                <name> Morning ride </name>
                <trkseg>
                  <trkpt lat="38.0" lon="140.0"><ele>10.5</ele></trkpt>
                  <trkpt lat="38.001" lon="140.0"></trkpt>
                </trkseg>
                <trkseg>
                  <trkpt lat="38.002" lon="140.0"><ele>12</ele></trkpt>
                </trkseg>
              </trk>
            </gpx>"#,
        )
        .expect("valid GPX");

        assert_eq!(raw.format, RouteFormat::Gpx);
        assert_eq!(raw.name.as_deref(), Some("Morning ride"));
        assert_eq!(raw.points.len(), 3);
        assert_eq!(raw.points[0].elevation_m, Some(10.5));
        assert_eq!(raw.points[1].elevation_m, None);
        assert_eq!(raw.points[2].position.lat_deg(), 38.002);
    }

    #[test]
    fn reads_gpx_routes_when_there_is_no_track() {
        let raw = parse(
            r#"<gpx version="1.0">
              <rte>
                <name>Planned</name>
                <rtept lat="-33.9" lon="151.2"/>
                <rtept lat="-33.91" lon="151.21"/>
              </rte>
            </gpx>"#,
        )
        .expect("valid GPX");

        assert_eq!(raw.name.as_deref(), Some("Planned"));
        assert_eq!(raw.points.len(), 2);
        assert_eq!(raw.points[0].position.lat_deg(), -33.9);
    }

    #[test]
    fn prefers_gpx_tracks_over_routes() {
        let raw = parse(
            r#"<gpx>
              <rte><rtept lat="1" lon="1"/></rte>
              <trk><trkseg><trkpt lat="2" lon="2"/></trkseg></trk>
            </gpx>"#,
        )
        .expect("valid GPX");

        assert_eq!(raw.points.len(), 1);
        assert_eq!(raw.points[0].position.lat_deg(), 2.0);
    }

    #[test]
    fn falls_back_to_the_gpx_metadata_name() {
        let raw = parse(
            r#"<gpx>
              <metadata><name>Loop</name></metadata>
              <trk><trkseg><trkpt lat="2" lon="2"/></trkseg></trk>
            </gpx>"#,
        )
        .expect("valid GPX");

        assert_eq!(raw.name.as_deref(), Some("Loop"));
    }

    #[test]
    fn skips_gpx_points_with_unusable_positions() {
        let raw = parse(
            r#"<gpx><trk><trkseg>
              <trkpt lat="95" lon="0"/>
              <trkpt lat="abc" lon="0"/>
              <trkpt lon="0"/>
              <trkpt lat="1" lon="2"><ele>NaN</ele></trkpt>
            </trkseg></trk></gpx>"#,
        )
        .expect("valid GPX");

        assert_eq!(raw.points.len(), 1);
        assert_eq!(raw.points[0].elevation_m, None);
    }

    #[test]
    fn reads_tcx_courses() {
        let raw = parse(
            r#"<TrainingCenterDatabase
                 xmlns="http://www.garmin.com/xmlschemas/TrainingCenterDatabase/v2">
              <Courses><Course>
                <Name>Hill loop</Name>
                <Track>
                  <Trackpoint>
                    <Position>
                      <LatitudeDegrees>35.0</LatitudeDegrees>
                      <LongitudeDegrees>-120.5</LongitudeDegrees>
                    </Position>
                    <AltitudeMeters>100.0</AltitudeMeters>
                  </Trackpoint>
                  <Trackpoint>
                    <Position>
                      <LatitudeDegrees>35.001</LatitudeDegrees>
                      <LongitudeDegrees>-120.5</LongitudeDegrees>
                    </Position>
                  </Trackpoint>
                </Track>
              </Course></Courses>
            </TrainingCenterDatabase>"#,
        )
        .expect("valid TCX");

        assert_eq!(raw.format, RouteFormat::Tcx);
        assert_eq!(raw.name.as_deref(), Some("Hill loop"));
        assert_eq!(raw.points.len(), 2);
        assert_eq!(raw.points[0].position.lon_deg(), -120.5);
        assert_eq!(raw.points[0].elevation_m, Some(100.0));
        assert_eq!(raw.points[1].elevation_m, None);
    }

    #[test]
    fn reads_tcx_activities_and_skips_points_without_a_position() {
        let raw = parse(
            r#"<TrainingCenterDatabase>
              <Activities><Activity Sport="Biking">
                <Lap>
                  <Track>
                    <Trackpoint><Time>2026-01-01T00:00:00Z</Time></Trackpoint>
                    <Trackpoint>
                      <Position>
                        <LatitudeDegrees>1</LatitudeDegrees>
                        <LongitudeDegrees>2</LongitudeDegrees>
                      </Position>
                    </Trackpoint>
                  </Track>
                </Lap>
                <Lap>
                  <Track>
                    <Trackpoint>
                      <Position>
                        <LatitudeDegrees>1.001</LatitudeDegrees>
                        <LongitudeDegrees>2</LongitudeDegrees>
                      </Position>
                    </Trackpoint>
                  </Track>
                </Lap>
              </Activity></Activities>
            </TrainingCenterDatabase>"#,
        )
        .expect("valid TCX");

        assert_eq!(raw.points.len(), 2);
        assert_eq!(raw.name, None);
    }

    #[test]
    fn elevation_can_be_filled_in_from_terrain() {
        let mut raw = parse(
            r#"<gpx><trk><trkseg>
              <trkpt lat="1" lon="2"/><trkpt lat="1.001" lon="2"/>
            </trkseg></trk></gpx>"#,
        )
        .expect("valid GPX");
        assert!(!raw.has_elevation());

        // No terrain data: nothing changes.
        assert!(!raw.fill_elevation_from(|_| None));
        assert!(!raw.elevation_from_terrain);

        assert!(raw.fill_elevation_from(|position| Some(position.lat_deg() * 1000.0)));
        assert!(raw.elevation_from_terrain);
        let filled = raw.points[1].elevation_m.expect("filled in");
        assert!((filled - 1001.0).abs() < 1e-6, "{filled}");
    }

    #[test]
    fn elevation_in_the_file_is_never_replaced() {
        let mut raw = parse(
            r#"<gpx><trk><trkseg>
              <trkpt lat="1" lon="2"><ele>50</ele></trkpt><trkpt lat="1.001" lon="2"/>
            </trkseg></trk></gpx>"#,
        )
        .expect("valid GPX");

        assert!(!raw.fill_elevation_from(|_| Some(999.0)));
        assert_eq!(raw.points[0].elevation_m, Some(50.0));
        assert_eq!(raw.points[1].elevation_m, None);
    }

    #[test]
    fn reports_files_that_are_not_routes() {
        assert!(matches!(
            parse("<kml></kml>"),
            Err(RouteError::UnknownFormat { root }) if root == "kml"
        ));
        assert!(matches!(parse("not xml"), Err(RouteError::Xml(_))));
        assert!(matches!(
            parse("<gpx><trk><trkseg/></trk></gpx>"),
            Err(RouteError::NoPoints)
        ));
    }
}
