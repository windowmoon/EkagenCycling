//! Deciding what a feature is from its tags (spec 4.2).

use crate::model::{AreaKind, Building, BuildingClass, LineKind, RoadClass};

/// The tags that matter, picked out of a feature's tag list.
///
/// Tags are read in one pass into this struct, so that classification does
/// not depend on the order tags happen to be stored in.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Tags<'a> {
    pub landuse: Option<&'a str>,
    pub natural: Option<&'a str>,
    pub waterway: Option<&'a str>,
    pub highway: Option<&'a str>,
    pub railway: Option<&'a str>,
    pub building: Option<&'a str>,
    pub shop: Option<&'a str>,
    pub levels: Option<&'a str>,
    pub height: Option<&'a str>,
    pub width: Option<&'a str>,
    pub bridge: Option<&'a str>,
    pub tunnel: Option<&'a str>,
    pub area: Option<&'a str>,
    pub kind: Option<&'a str>,
}

impl<'a> Tags<'a> {
    pub fn from_iter(tags: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        let mut found = Self::default();
        for (key, value) in tags {
            let slot = match key {
                "landuse" => &mut found.landuse,
                "natural" => &mut found.natural,
                "waterway" => &mut found.waterway,
                "highway" => &mut found.highway,
                "railway" => &mut found.railway,
                "building" => &mut found.building,
                "shop" => &mut found.shop,
                "building:levels" => &mut found.levels,
                "height" => &mut found.height,
                "width" => &mut found.width,
                "bridge" => &mut found.bridge,
                "tunnel" => &mut found.tunnel,
                "area" => &mut found.area,
                "type" => &mut found.kind,
                _ => continue,
            };
            *slot = Some(value);
        }
        found
    }

    /// What kind of area these tags describe, if any.
    pub fn area_kind(&self) -> Option<AreaKind> {
        // A building is a building whatever land it stands on.
        if self.building.is_some_and(|value| value != "no") {
            return Some(AreaKind::Building);
        }
        let from_natural = self.natural.and_then(|value| {
            Some(match value {
                "wood" => AreaKind::Forest,
                "water" => AreaKind::Water,
                "grassland" => AreaKind::Grass,
                "scrub" | "heath" => AreaKind::Scrub,
                "sand" | "beach" | "desert" => AreaKind::Sand,
                "bare_rock" | "scree" => AreaKind::Rock,
                "wetland" => AreaKind::Wetland,
                "glacier" => AreaKind::Glacier,
                _ => return None,
            })
        });
        let from_landuse = self.landuse.and_then(|value| {
            Some(match value {
                "forest" => AreaKind::Forest,
                "farmland" | "farmyard" => AreaKind::Farmland,
                "orchard" => AreaKind::Orchard,
                "vineyard" => AreaKind::Vineyard,
                "meadow" | "grass" => AreaKind::Grass,
                "residential" => AreaKind::Residential,
                "commercial" | "retail" => AreaKind::Commercial,
                "industrial" => AreaKind::Industrial,
                "reservoir" | "basin" => AreaKind::Water,
                _ => return None,
            })
        });
        let from_waterway = match self.waterway {
            Some("riverbank" | "dock") => Some(AreaKind::Water),
            _ => None,
        };
        from_natural.or(from_landuse).or(from_waterway)
    }

    /// What kind of line these tags describe, if any.
    pub fn line_kind(&self) -> Option<LineKind> {
        if let Some(highway) = self.highway {
            // A closed way tagged as an area (a square, say) is not a road.
            if self.area == Some("yes") {
                return None;
            }
            let class = match highway {
                "motorway" | "motorway_link" => RoadClass::Motorway,
                "trunk" | "trunk_link" => RoadClass::Trunk,
                "primary" | "primary_link" => RoadClass::Primary,
                "secondary" | "secondary_link" => RoadClass::Secondary,
                "tertiary" | "tertiary_link" => RoadClass::Tertiary,
                "unclassified" | "residential" | "living_street" | "road" => RoadClass::Minor,
                "service" => RoadClass::Service,
                "track" => RoadClass::Track,
                "cycleway" => RoadClass::Cycleway,
                "path" | "footway" | "pedestrian" | "bridleway" | "steps" => RoadClass::Path,
                // Roads being built or planned, and anything unknown.
                _ => return None,
            };
            return Some(LineKind::Road(class));
        }
        if matches!(
            self.railway,
            Some("rail" | "light_rail" | "narrow_gauge" | "tram" | "subway" | "monorail")
        ) {
            return Some(LineKind::Railway);
        }
        match self.waterway {
            Some("river") => return Some(LineKind::River),
            Some("stream" | "canal" | "drain" | "ditch") => return Some(LineKind::Stream),
            _ => {}
        }
        if self.natural == Some("tree_row") {
            return Some(LineKind::TreeRow);
        }
        None
    }

    /// Whether these are the tags of a multipolygon relation.
    pub fn is_multipolygon(&self) -> bool {
        self.kind == Some("multipolygon")
    }

    /// The building details in these tags. Call only for buildings.
    pub fn building(&self) -> Building {
        let class = match self.building.unwrap_or("yes") {
            "house" | "detached" | "semidetached_house" | "bungalow" | "terrace" => {
                BuildingClass::House
            }
            "apartments" | "residential" | "dormitory" => BuildingClass::Apartments,
            "retail" | "commercial" | "supermarket" | "kiosk" => BuildingClass::Shop,
            "office" => BuildingClass::Office,
            "industrial" | "warehouse" | "factory" => BuildingClass::Industrial,
            // A building with a shop in it is a shop, whatever else it is.
            _ if self.shop.is_some() => BuildingClass::Shop,
            _ => BuildingClass::Unknown,
        };
        Building {
            class,
            levels: self
                .levels
                .and_then(|value| value.trim().parse::<f32>().ok())
                .filter(|levels| levels.is_finite() && *levels > 0.0 && *levels < 300.0),
            height_m: self
                .height
                .and_then(parse_length_m)
                .map(|metres| metres as f32),
        }
    }

    /// Whether the feature is a bridge.
    pub fn is_bridge(&self) -> bool {
        self.bridge.is_some_and(|value| value != "no")
    }

    /// Whether the feature is in a tunnel.
    pub fn is_tunnel(&self) -> bool {
        self.tunnel.is_some_and(|value| value != "no")
    }

    /// The tagged width in metres, if there is a usable one.
    pub fn width_m(&self) -> Option<f32> {
        self.width
            .and_then(parse_length_m)
            .map(|metres| metres as f32)
    }
}

/// Reads a length tag such as `height` or `width` as metres.
///
/// A plain number is metres. Units are converted: `12 m`, `40 ft`, `40'`,
/// `12'6"`, `1.5 km`, `0.3 mi`. A decimal comma is accepted. Anything that
/// cannot be understood, and anything negative or absurd, gives `None`, and
/// the caller falls back to its default (spec 4.2).
pub fn parse_length_m(value: &str) -> Option<f64> {
    const FOOT_M: f64 = 0.3048;
    const INCH_M: f64 = 0.0254;
    let text = value.trim().to_lowercase().replace(',', ".");
    let number = |text: &str| text.trim().parse::<f64>().ok();

    let metres = if let Some((feet, rest)) = text.split_once('\'') {
        // Feet and optional inches: 12'6" or 12'.
        let inches = rest.trim().trim_end_matches('"').trim();
        let inches = if inches.is_empty() {
            0.0
        } else {
            number(inches)?
        };
        number(feet)? * FOOT_M + inches * INCH_M
    } else if let Some(feet) = text
        .strip_suffix("ft")
        .or_else(|| text.strip_suffix("feet"))
    {
        number(feet)? * FOOT_M
    } else if let Some(km) = text.strip_suffix("km") {
        number(km)? * 1000.0
    } else if let Some(miles) = text.strip_suffix("mi") {
        number(miles)? * 1609.344
    } else if let Some(metres) = text
        .strip_suffix("metres")
        .or_else(|| text.strip_suffix("meters"))
        .or_else(|| text.strip_suffix('m'))
    {
        number(metres)?
    } else {
        number(&text)?
    };
    (metres.is_finite() && metres > 0.0 && metres < 10_000.0).then_some(metres)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags<'a>(pairs: &[(&'a str, &'a str)]) -> Tags<'a> {
        Tags::from_iter(pairs.iter().copied())
    }

    #[test]
    fn areas_are_classified_by_the_table_in_the_specification() {
        let cases = [
            (("landuse", "forest"), AreaKind::Forest),
            (("natural", "wood"), AreaKind::Forest),
            (("landuse", "farmland"), AreaKind::Farmland),
            (("landuse", "farmyard"), AreaKind::Farmland),
            (("landuse", "orchard"), AreaKind::Orchard),
            (("landuse", "vineyard"), AreaKind::Vineyard),
            (("landuse", "residential"), AreaKind::Residential),
            (("landuse", "commercial"), AreaKind::Commercial),
            (("landuse", "retail"), AreaKind::Commercial),
            (("landuse", "industrial"), AreaKind::Industrial),
            (("natural", "water"), AreaKind::Water),
            (("natural", "grassland"), AreaKind::Grass),
            (("landuse", "meadow"), AreaKind::Grass),
            (("landuse", "grass"), AreaKind::Grass),
            (("natural", "scrub"), AreaKind::Scrub),
            (("natural", "heath"), AreaKind::Scrub),
            (("natural", "sand"), AreaKind::Sand),
            (("natural", "beach"), AreaKind::Sand),
            (("natural", "desert"), AreaKind::Sand),
            (("natural", "bare_rock"), AreaKind::Rock),
            (("natural", "scree"), AreaKind::Rock),
            (("natural", "wetland"), AreaKind::Wetland),
            (("natural", "glacier"), AreaKind::Glacier),
            (("building", "yes"), AreaKind::Building),
        ];
        for (pair, expected) in cases {
            assert_eq!(tags(&[pair]).area_kind(), Some(expected), "{pair:?}");
        }
    }

    #[test]
    fn unknown_tags_are_ignored() {
        assert_eq!(tags(&[("landuse", "something_new")]).area_kind(), None);
        assert_eq!(
            tags(&[("amenity", "parking"), ("name", "P1")]).area_kind(),
            None
        );
        assert_eq!(tags(&[("highway", "proposed")]).line_kind(), None);
        assert_eq!(tags(&[("building", "no")]).area_kind(), None);
        assert_eq!(tags(&[]).area_kind(), None);
        assert_eq!(tags(&[]).line_kind(), None);
    }

    #[test]
    fn the_order_of_tags_does_not_matter() {
        let forward = tags(&[("landuse", "residential"), ("building", "house")]);
        let backward = tags(&[("building", "house"), ("landuse", "residential")]);
        assert_eq!(forward.area_kind(), Some(AreaKind::Building));
        assert_eq!(forward.area_kind(), backward.area_kind());
    }

    #[test]
    fn lines_are_classified() {
        let road = |value| tags(&[("highway", value)]).line_kind();
        assert_eq!(road("motorway"), Some(LineKind::Road(RoadClass::Motorway)));
        assert_eq!(
            road("primary_link"),
            Some(LineKind::Road(RoadClass::Primary))
        );
        assert_eq!(road("residential"), Some(LineKind::Road(RoadClass::Minor)));
        assert_eq!(road("cycleway"), Some(LineKind::Road(RoadClass::Cycleway)));
        assert_eq!(road("path"), Some(LineKind::Road(RoadClass::Path)));
        assert_eq!(road("track"), Some(LineKind::Road(RoadClass::Track)));
        assert_eq!(
            tags(&[("railway", "rail")]).line_kind(),
            Some(LineKind::Railway)
        );
        assert_eq!(
            tags(&[("waterway", "river")]).line_kind(),
            Some(LineKind::River)
        );
        assert_eq!(
            tags(&[("waterway", "ditch")]).line_kind(),
            Some(LineKind::Stream)
        );
        assert_eq!(
            tags(&[("natural", "tree_row")]).line_kind(),
            Some(LineKind::TreeRow)
        );
        // A pedestrian square is an area, not a road.
        assert_eq!(
            tags(&[("highway", "pedestrian"), ("area", "yes")]).line_kind(),
            None
        );
    }

    #[test]
    fn buildings_are_described() {
        let house = tags(&[("building", "detached"), ("building:levels", "2")]).building();
        assert_eq!(house.class, BuildingClass::House);
        assert_eq!(house.levels, Some(2.0));
        assert_eq!(house.height_m, None);

        let shop = tags(&[("building", "yes"), ("shop", "bakery"), ("height", "20 ft")]).building();
        assert_eq!(shop.class, BuildingClass::Shop);
        assert!((shop.height_m.expect("tagged") - 6.096).abs() < 1e-3);

        let unknown = tags(&[("building", "yes"), ("building:levels", "many")]).building();
        assert_eq!(unknown.class, BuildingClass::Unknown);
        assert_eq!(unknown.levels, None);
        assert_eq!(
            tags(&[("building", "apartments")]).building().class,
            BuildingClass::Apartments
        );
        assert_eq!(
            tags(&[("building", "warehouse")]).building().class,
            BuildingClass::Industrial
        );
    }

    #[test]
    fn bridges_and_tunnels_are_noticed() {
        assert!(tags(&[("bridge", "yes")]).is_bridge());
        assert!(tags(&[("bridge", "viaduct")]).is_bridge());
        assert!(!tags(&[("bridge", "no")]).is_bridge());
        assert!(tags(&[("tunnel", "yes")]).is_tunnel());
        assert!(!tags(&[]).is_tunnel());
    }

    #[test]
    fn lengths_with_and_without_units_are_read_as_metres() {
        let close = |value: &str, expected: f64| {
            let metres = parse_length_m(value).unwrap_or_else(|| panic!("{value:?} is valid"));
            assert!((metres - expected).abs() < 1e-6, "{value:?} gave {metres}");
        };
        close("12", 12.0);
        close(" 12.5 ", 12.5);
        close("12 m", 12.0);
        close("12m", 12.0);
        close("3,5", 3.5);
        close("40 ft", 12.192);
        close("40'", 12.192);
        close("12'6\"", 3.81);
        close("1.5 km", 1500.0);
        close("0.3 mi", 482.8032);
        close("7 metres", 7.0);
    }

    #[test]
    fn lengths_that_make_no_sense_are_rejected() {
        for value in ["", "tall", "-5", "0", "NaN", "1e9", "12 furlongs", "'"] {
            assert_eq!(parse_length_m(value), None, "{value:?}");
        }
    }
}
