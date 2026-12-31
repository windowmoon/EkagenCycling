//! Geofabrik's list of regions, and choosing the regions a route needs.
//!
//! Geofabrik publishes a machine-readable list of its extracts: for each
//! region an identifier, its parent region, the URL of its `.osm.pbf` file
//! and its outline (spec 4.5.3). Regions nest: Japan contains Tōhoku, and
//! the same data is in both files. The smallest region that covers a place
//! is the one to download.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::Path;
use std::time::{Duration, SystemTime};

use ekagen_datastore::write_atomically;
use ekagen_geo::LatLon;
use serde::Deserialize;

use crate::{FetchSettings, Transport};

/// Why the list of regions could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionIndexError(pub String);

impl fmt::Display for RegionIndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the list of map regions could not be used: {}", self.0)
    }
}

impl std::error::Error for RegionIndexError {}

/// One downloadable region.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    /// Geofabrik's identifier, such as `tohoku` or `us/california`.
    pub id: String,
    /// The display name, such as `Tōhoku region`.
    pub name: String,
    /// The URL of the region's `.osm.pbf` file.
    pub pbf_url: String,
    /// How many regions contain this one: 0 for a continent.
    depth: usize,
    /// The outline: polygons as `[longitude, latitude]` rings, the first
    /// ring of each being the outside and the rest holes.
    polygons: Vec<Vec<Vec<[f64; 2]>>>,
    /// The box around the outline: west, south, east, north.
    bounds: [f64; 4],
}

impl Region {
    /// The file name the region's data is stored under. Slashes in the
    /// identifier are replaced, so that every region is one file in one
    /// folder.
    pub fn file_name(&self) -> String {
        format!("{}.osm.pbf", self.id.replace('/', "__"))
    }

    /// Whether `position` is inside the region's outline.
    pub fn contains(&self, position: LatLon) -> bool {
        let point = [position.lon_deg(), position.lat_deg()];
        let [west, south, east, north] = self.bounds;
        if point[0] < west || point[0] > east || point[1] < south || point[1] > north {
            return false;
        }
        self.polygons.iter().any(|rings| {
            let mut rings = rings.iter();
            let outside = rings.next().is_some_and(|ring| ring_contains(ring, point));
            outside && !rings.any(|hole| ring_contains(hole, point))
        })
    }

    /// The area of the box around the region, in square degrees. Only used
    /// to rank regions against each other.
    fn bounds_area(&self) -> f64 {
        let [west, south, east, north] = self.bounds;
        (east - west) * (north - south)
    }
}

/// Whether `point` is inside the closed ring, by counting how many of the
/// ring's edges a line running east from the point crosses.
fn ring_contains(ring: &[[f64; 2]], point: [f64; 2]) -> bool {
    let mut inside = false;
    let mut previous = match ring.last() {
        Some(last) => *last,
        None => return false,
    };
    for &current in ring {
        let crosses = (current[1] > point[1]) != (previous[1] > point[1]);
        if crosses {
            let x = previous[0]
                + (point[1] - previous[1]) / (current[1] - previous[1])
                    * (current[0] - previous[0]);
            if point[0] < x {
                inside = !inside;
            }
        }
        previous = current;
    }
    inside
}

/// The list of regions.
#[derive(Debug, Clone, PartialEq)]
pub struct RegionIndex {
    /// Sorted by identifier.
    regions: Vec<Region>,
}

#[derive(Deserialize)]
struct RawIndex {
    features: Vec<RawFeature>,
}

#[derive(Deserialize)]
struct RawFeature {
    properties: RawProperties,
    geometry: Option<RawGeometry>,
}

#[derive(Deserialize)]
struct RawProperties {
    id: String,
    parent: Option<String>,
    name: Option<String>,
    #[serde(default)]
    urls: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct RawGeometry {
    #[serde(rename = "type")]
    kind: String,
    coordinates: serde_json::Value,
}

impl RegionIndex {
    /// Parses Geofabrik's `index-v1.json`.
    ///
    /// Entries without a `.osm.pbf` file or without an outline are left
    /// out; they cannot be used.
    pub fn from_json(text: &str) -> Result<Self, RegionIndexError> {
        let raw: RawIndex =
            serde_json::from_str(text).map_err(|error| RegionIndexError(error.to_string()))?;
        let parents: HashMap<&str, Option<&str>> = raw
            .features
            .iter()
            .map(|feature| {
                (
                    feature.properties.id.as_str(),
                    feature.properties.parent.as_deref(),
                )
            })
            .collect();
        let depth_of = |id: &str| {
            let mut depth = 0;
            let mut current = id;
            // The limit guards against a loop in the data.
            while let Some(Some(parent)) = parents.get(current)
                && depth < 16
            {
                depth += 1;
                current = parent;
            }
            depth
        };

        let mut regions = Vec::new();
        for feature in &raw.features {
            let properties = &feature.properties;
            let Some(pbf_url) = properties.urls.get("pbf") else {
                continue;
            };
            let Some(polygons) = feature.geometry.as_ref().and_then(polygons_of) else {
                continue;
            };
            let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for point in polygons.iter().flatten().flatten() {
                bounds[0] = bounds[0].min(point[0]);
                bounds[1] = bounds[1].min(point[1]);
                bounds[2] = bounds[2].max(point[0]);
                bounds[3] = bounds[3].max(point[1]);
            }
            regions.push(Region {
                id: properties.id.clone(),
                name: properties
                    .name
                    .clone()
                    .unwrap_or_else(|| properties.id.clone()),
                pbf_url: pbf_url.clone(),
                depth: depth_of(&properties.id),
                polygons,
                bounds,
            });
        }
        if regions.is_empty() {
            return Err(RegionIndexError("it lists no regions".to_owned()));
        }
        regions.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Self { regions })
    }

    /// The number of regions.
    pub fn len(&self) -> usize {
        self.regions.len()
    }

    /// Whether the list is empty. It never is; a list without regions is
    /// rejected when it is read.
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// The region with the given identifier.
    pub fn get(&self, id: &str) -> Option<&Region> {
        self.regions
            .binary_search_by(|region| region.id.as_str().cmp(id))
            .ok()
            .map(|index| &self.regions[index])
    }

    /// The smallest region containing `position`: the most deeply nested
    /// one, and among equals the one with the smallest outline box.
    pub fn smallest_containing(&self, position: LatLon) -> Option<&Region> {
        self.regions
            .iter()
            .filter(|region| region.contains(position))
            .min_by(|a, b| {
                b.depth
                    .cmp(&a.depth)
                    .then(a.bounds_area().total_cmp(&b.bounds_area()))
                    .then(a.id.cmp(&b.id))
            })
    }

    /// The regions needed to cover all of `positions`: the smallest region
    /// for each, without duplicates, sorted by identifier. Positions no
    /// region covers (open sea) are skipped.
    pub fn covering(&self, positions: impl IntoIterator<Item = LatLon>) -> Vec<&Region> {
        let mut found: BTreeMap<&str, &Region> = BTreeMap::new();
        // Consecutive positions are almost always in the same region, so
        // try the last answer first.
        let mut last: Option<&Region> = None;
        for position in positions {
            let region = match last {
                Some(region) if region.contains(position) && self.is_leaf_for(region, position) => {
                    Some(region)
                }
                _ => self.smallest_containing(position),
            };
            if let Some(region) = region {
                found.insert(region.id.as_str(), region);
                last = Some(region);
            }
        }
        found.into_values().collect()
    }

    /// Whether no region nested more deeply than `region` contains
    /// `position`.
    fn is_leaf_for(&self, region: &Region, position: LatLon) -> bool {
        !self
            .regions
            .iter()
            .any(|other| other.depth > region.depth && other.contains(position))
    }
}

/// The polygons of a GeoJSON `Polygon` or `MultiPolygon`.
fn polygons_of(geometry: &RawGeometry) -> Option<Vec<Vec<Vec<[f64; 2]>>>> {
    match geometry.kind.as_str() {
        "MultiPolygon" => serde_json::from_value(geometry.coordinates.clone()).ok(),
        "Polygon" => serde_json::from_value(geometry.coordinates.clone())
            .ok()
            .map(|polygon| vec![polygon]),
        _ => None,
    }
}

/// Returns the list of regions, from the saved copy at `cache_path` if
/// there is a recent one, and from the network otherwise.
///
/// Call this only when a download is needed anyway: it may contact the
/// server. A saved copy that is too old is still used if the server cannot
/// be reached.
pub fn fetch_region_index(
    cache_path: &Path,
    transport: &dyn Transport,
    settings: &FetchSettings,
    now: SystemTime,
) -> Result<RegionIndex, RegionIndexError> {
    let cached = std::fs::read_to_string(cache_path)
        .ok()
        .and_then(|text| RegionIndex::from_json(&text).ok());
    let age = std::fs::metadata(cache_path)
        .and_then(|metadata| metadata.modified())
        .ok()
        // A copy dated in the future (the clock was set back, or the file
        // was written a moment after `now` was read) counts as fresh.
        .map(|modified| now.duration_since(modified).unwrap_or(Duration::ZERO))
        .unwrap_or(Duration::MAX);
    if let Some(index) = &cached
        && age <= settings.region_index_max_age
    {
        return Ok(index.clone());
    }

    let fetched = transport
        .get(&settings.region_index_url)
        .map_err(|error| RegionIndexError(error.to_string()))
        .and_then(|response| {
            if response.status == 200 {
                String::from_utf8(response.body)
                    .map_err(|error| RegionIndexError(error.to_string()))
            } else {
                Err(RegionIndexError(format!(
                    "the server answered {}",
                    response.status
                )))
            }
        })
        .and_then(|text| RegionIndex::from_json(&text).map(|index| (index, text)));
    match (fetched, cached) {
        (Ok((index, text)), _) => {
            // Failing to save the copy only costs a download next time.
            let _ = write_atomically(cache_path, text.as_bytes());
            Ok(index)
        }
        (Err(_), Some(index)) => Ok(index),
        (Err(error), None) => Err(error),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    /// A small list in Geofabrik's format: a continent, a country inside
    /// it, two regions inside the country, and an island with a hole.
    ///
    /// ```text
    /// asia     0..40 E, 0..40 N
    /// japan   10..30 E, 10..30 N        (in asia)
    /// north   10..30 E, 20..30 N        (in japan)
    /// south   10..30 E, 10..20 N        (in japan)
    /// ring    50..60 E, 0..10 N with a hole 53..57 E, 3..7 N
    /// ```
    pub const INDEX_JSON: &str = r#"{
      "type": "FeatureCollection",
      "features": [
        {"type": "Feature",
         "properties": {"id": "asia", "name": "Asia",
                        "urls": {"pbf": "https://dl.invalid/asia-latest.osm.pbf"}},
         "geometry": {"type": "MultiPolygon",
                      "coordinates": [[[[0,0],[40,0],[40,40],[0,40],[0,0]]]]}},
        {"type": "Feature",
         "properties": {"id": "japan", "parent": "asia", "name": "Japan",
                        "urls": {"pbf": "https://dl.invalid/asia/japan-latest.osm.pbf"}},
         "geometry": {"type": "MultiPolygon",
                      "coordinates": [[[[10,10],[30,10],[30,30],[10,30],[10,10]]]]}},
        {"type": "Feature",
         "properties": {"id": "north", "parent": "japan", "name": "North",
                        "urls": {"pbf": "https://dl.invalid/asia/japan/north-latest.osm.pbf"}},
         "geometry": {"type": "MultiPolygon",
                      "coordinates": [[[[10,20],[30,20],[30,30],[10,30],[10,20]]]]}},
        {"type": "Feature",
         "properties": {"id": "us/south", "parent": "japan", "name": "South",
                        "urls": {"pbf": "https://dl.invalid/asia/japan/south-latest.osm.pbf"}},
         "geometry": {"type": "MultiPolygon",
                      "coordinates": [[[[10,10],[30,10],[30,20],[10,20],[10,10]]]]}},
        {"type": "Feature",
         "properties": {"id": "ring", "name": "Ring",
                        "urls": {"pbf": "https://dl.invalid/ring-latest.osm.pbf"}},
         "geometry": {"type": "Polygon",
                      "coordinates": [[[50,0],[60,0],[60,10],[50,10],[50,0]],
                                      [[53,3],[57,3],[57,7],[53,7],[53,3]]]}},
        {"type": "Feature",
         "properties": {"id": "no-file", "name": "No file", "urls": {}},
         "geometry": {"type": "MultiPolygon",
                      "coordinates": [[[[0,0],[1,0],[1,1],[0,1],[0,0]]]]}}
      ]
    }"#;
}

#[cfg(test)]
mod tests {
    use super::test_support::INDEX_JSON;
    use super::*;
    use crate::{FileInfo, HttpResponse, StreamResponse, TransportError};
    use std::sync::Mutex;

    fn p(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon).expect("valid coordinate")
    }

    fn index() -> RegionIndex {
        RegionIndex::from_json(INDEX_JSON).expect("a valid list")
    }

    fn ids(regions: &[&Region]) -> Vec<String> {
        regions.iter().map(|region| region.id.clone()).collect()
    }

    #[test]
    fn reads_regions_that_can_be_downloaded() {
        let index = index();
        assert_eq!(index.len(), 5, "the entry without a file is left out");
        let north = index.get("north").expect("listed");
        assert_eq!(north.name, "North");
        assert_eq!(
            north.pbf_url,
            "https://dl.invalid/asia/japan/north-latest.osm.pbf"
        );
        assert!(index.get("no-file").is_none());
    }

    #[test]
    fn file_names_have_no_slashes() {
        let index = index();
        assert_eq!(
            index.get("north").expect("listed").file_name(),
            "north.osm.pbf"
        );
        assert_eq!(
            index.get("us/south").expect("listed").file_name(),
            "us__south.osm.pbf"
        );
    }

    #[test]
    fn the_most_deeply_nested_region_wins() {
        let index = index();
        let id = |lat, lon| {
            index
                .smallest_containing(p(lat, lon))
                .map(|region| region.id.as_str())
        };
        assert_eq!(id(25.0, 20.0), Some("north"));
        assert_eq!(id(15.0, 20.0), Some("us/south"));
        // In Asia but outside Japan.
        assert_eq!(id(5.0, 5.0), Some("asia"));
        // Nowhere.
        assert_eq!(id(-10.0, 100.0), None);
    }

    #[test]
    fn holes_are_outside() {
        let index = index();
        assert!(index.get("ring").expect("listed").contains(p(1.0, 51.0)));
        assert!(!index.get("ring").expect("listed").contains(p(5.0, 55.0)));
        assert_eq!(index.smallest_containing(p(5.0, 55.0)), None);
    }

    #[test]
    fn a_route_across_a_border_needs_both_regions() {
        let index = index();
        let route = (0..=20).map(|step| p(15.0 + f64::from(step) * 0.5, 20.0));
        assert_eq!(ids(&index.covering(route)), ["north", "us/south"]);
    }

    #[test]
    fn a_route_inside_one_region_needs_one_region() {
        let index = index();
        let route = (0..=20).map(|step| p(22.0 + f64::from(step) * 0.1, 15.0));
        assert_eq!(ids(&index.covering(route)), ["north"]);
        assert!(index.covering([p(-10.0, 100.0)]).is_empty());
    }

    #[test]
    fn leaving_a_nested_region_is_noticed() {
        // From inside Japan out into the rest of Asia and back.
        let index = index();
        let route = [p(25.0, 20.0), p(35.0, 20.0), p(25.0, 20.0)];
        assert_eq!(ids(&index.covering(route)), ["asia", "north"]);
    }

    #[test]
    fn unusable_lists_are_rejected() {
        assert!(RegionIndex::from_json("not json").is_err());
        assert!(RegionIndex::from_json(r#"{"features": []}"#).is_err());
    }

    /// A transport that serves the list of regions, or fails.
    struct IndexServer {
        body: Option<&'static str>,
        requests: Mutex<usize>,
    }

    impl Transport for IndexServer {
        fn get(&self, _: &str) -> Result<HttpResponse, TransportError> {
            *self.requests.lock().expect("not poisoned") += 1;
            match self.body {
                Some(body) => Ok(HttpResponse {
                    status: 200,
                    body: body.as_bytes().to_vec(),
                }),
                None => Err(TransportError("offline".to_owned())),
            }
        }

        fn head(&self, _: &str) -> Result<FileInfo, TransportError> {
            unreachable!("the list is fetched with GET")
        }

        fn get_stream(
            &self,
            _: &str,
            _: Option<u64>,
            _: Option<&str>,
        ) -> Result<StreamResponse, TransportError> {
            unreachable!("the list is fetched with GET")
        }
    }

    fn temp_file(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ekagen-regions-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("index.json")
    }

    #[test]
    fn the_list_is_fetched_once_and_then_reused() {
        let path = temp_file("reuse");
        let server = IndexServer {
            body: Some(INDEX_JSON),
            requests: Mutex::new(0),
        };
        let settings = FetchSettings::default();
        let now = SystemTime::now();

        let first = fetch_region_index(&path, &server, &settings, now).expect("fetched");
        let second = fetch_region_index(&path, &server, &settings, now).expect("from the copy");

        assert_eq!(first, second);
        assert_eq!(*server.requests.lock().expect("not poisoned"), 1);
        let _ = std::fs::remove_dir_all(path.parent().expect("has a parent"));
    }

    #[test]
    fn a_copy_dated_in_the_future_counts_as_fresh() {
        let path = temp_file("future");
        let server = IndexServer {
            body: Some(INDEX_JSON),
            requests: Mutex::new(0),
        };
        let settings = FetchSettings::default();
        fetch_region_index(&path, &server, &settings, SystemTime::now()).expect("fetched");

        // The clock now reads an hour earlier than when the copy was saved.
        let earlier = SystemTime::now() - Duration::from_secs(3600);
        fetch_region_index(&path, &server, &settings, earlier).expect("from the copy");

        assert_eq!(*server.requests.lock().expect("not poisoned"), 1);
        let _ = std::fs::remove_dir_all(path.parent().expect("has a parent"));
    }

    #[test]
    fn an_old_copy_is_refreshed_but_still_used_if_the_server_is_unreachable() {
        let path = temp_file("old");
        let settings = FetchSettings::default();
        let online = IndexServer {
            body: Some(INDEX_JSON),
            requests: Mutex::new(0),
        };
        fetch_region_index(&path, &online, &settings, SystemTime::now()).expect("fetched");

        // A year later the copy is too old.
        let later = SystemTime::now() + Duration::from_secs(365 * 24 * 3600);
        fetch_region_index(&path, &online, &settings, later).expect("fetched again");
        assert_eq!(*online.requests.lock().expect("not poisoned"), 2);

        let offline = IndexServer {
            body: None,
            requests: Mutex::new(0),
        };
        let index = fetch_region_index(&path, &offline, &settings, later).expect("the old copy");
        assert_eq!(index.len(), 5);
        let _ = std::fs::remove_dir_all(path.parent().expect("has a parent"));
    }

    #[test]
    fn without_a_copy_or_a_connection_there_is_no_list() {
        let path = temp_file("none");
        let offline = IndexServer {
            body: None,
            requests: Mutex::new(0),
        };
        let result = fetch_region_index(
            &path,
            &offline,
            &FetchSettings::default(),
            SystemTime::now(),
        );
        assert!(result.is_err());
    }
}
