//! Describes the sets of 3D parts placed in the world (spec 4.4).
//!
//! A part set is a directory of glTF files with one RON file that says what
//! each file is: its kind, its size in metres, which way its front faces,
//! and where it came from. World generation picks parts from this
//! description alone; only the application reads the glTF files.
//!
//! This crate does not depend on Bevy and never opens a model file.
//!
//! The description is an input of world generation (spec 5.6): parts keep
//! the order they have in the file, and every lookup returns them in that
//! order.

mod model;

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use model::{ModelError, PartMesh};

/// What a part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PartKind {
    House,
    Apartments,
    Shop,
    Office,
    Industrial,
    /// A building that is recognizably a hospital. Not used for buildings
    /// in general: a town is not full of hospitals.
    Hospital,
    Conifer,
    Broadleaf,
    Shrub,
    Rock,
    /// A small boat, for lakes and rivers as well as the sea.
    Boat,
    /// A ship, for the sea and large lakes.
    Ship,
    /// The engine at the head of a train of wagons.
    Locomotive,
    /// A wagon or carriage pulled by a locomotive.
    Wagon,
    /// The leading car of a set of railcars, with the driver's cab. Its
    /// front faces +z.
    RailcarHead,
    /// A car of a set of railcars that follows the leading car. The two
    /// that go with a leading car come right after it in the part set's
    /// order of this kind: the set's first head goes with the first two
    /// of these, the second head with the next two, and so on.
    Railcar,
    /// A tram, which runs alone.
    Tram,
}

/// The side of the model that is its front, in the axes of the glTF file
/// (x right, y up, z towards the viewer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Front {
    /// The glTF convention.
    #[default]
    PlusZ,
    MinusZ,
    PlusX,
    MinusX,
}

/// The licenses a bundled part may have (spec 4.4, 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum License {
    /// CC0 1.0, the default for third-party parts.
    Cc0,
    /// CC BY 4.0. The author must be credited.
    CcBy4,
    /// Made for this project and licensed like its code.
    Project,
}

impl License {
    /// The SPDX expression of the license.
    pub fn spdx(self) -> &'static str {
        match self {
            Self::Cc0 => "CC0-1.0",
            Self::CcBy4 => "CC-BY-4.0",
            Self::Project => "MIT OR Apache-2.0",
        }
    }
}

/// Where parts came from: one kit, pack or author.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// The name parts use to refer to this source.
    pub id: String,
    pub title: String,
    pub author: String,
    pub license: License,
    /// The page the parts were obtained from.
    pub url: String,
}

/// One 3D part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// The name of the part, unique in its set.
    pub id: String,
    pub kind: PartKind,
    /// The glTF or GLB file, relative to the directory of the part set,
    /// with `/` between components.
    pub file: String,
    /// The [`Source::id`] of where the part came from.
    pub source: String,
    /// What to multiply the model's own units by to get metres.
    #[serde(default = "one")]
    pub scale: f32,
    /// The size of the base across the front, in metres, after scaling.
    pub width_m: f32,
    /// The size of the base from front to back, in metres, after scaling.
    pub depth_m: f32,
    /// The height in metres, after scaling.
    pub height_m: f32,
    #[serde(default)]
    pub front: Front,
}

fn one() -> f32 {
    1.0
}

/// A set of parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartSet {
    pub name: String,
    /// The version of the contents. A world records the version it was
    /// generated with (spec 5.7).
    pub version: u32,
    pub sources: Vec<Source>,
    pub parts: Vec<Part>,
}

impl PartSet {
    /// Reads a part set from RON text and checks it.
    pub fn from_ron(text: &str) -> Result<Self, PartSetError> {
        let set: Self =
            ron::from_str(text).map_err(|error| PartSetError::Syntax(error.to_string()))?;
        set.check()?;
        Ok(set)
    }

    /// Reads a part set from a file.
    pub fn load(path: &Path) -> Result<Self, PartSetError> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| PartSetError::Io(format!("{}: {error}", path.display())))?;
        Self::from_ron(&text)
    }

    /// The parts of one kind, in file order.
    pub fn parts_of(&self, kind: PartKind) -> impl Iterator<Item = &Part> {
        self.parts.iter().filter(move |part| part.kind == kind)
    }

    /// The part with this name.
    pub fn part(&self, id: &str) -> Option<&Part> {
        self.parts.iter().find(|part| part.id == id)
    }

    /// Reads the model of a part of this set, which is in `directory`,
    /// scaled to metres.
    pub fn load_mesh(&self, directory: &Path, part: &Part) -> Result<PartMesh, ModelError> {
        PartMesh::load(&directory.join(&part.file), part.scale)
    }

    /// The source with this name.
    pub fn source(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|source| source.id == id)
    }

    fn check(&self) -> Result<(), PartSetError> {
        let invalid = |what: String| Err(PartSetError::Invalid(what));

        let mut source_ids = BTreeSet::new();
        for source in &self.sources {
            if source.id.is_empty() || !source_ids.insert(source.id.as_str()) {
                return invalid(format!("source id {:?} is empty or used twice", source.id));
            }
            if source.title.trim().is_empty()
                || source.author.trim().is_empty()
                || source.url.trim().is_empty()
            {
                return invalid(format!(
                    "source {:?} needs a title, an author and a URL",
                    source.id
                ));
            }
        }

        let mut part_ids = BTreeSet::new();
        for part in &self.parts {
            if part.id.is_empty() || !part_ids.insert(part.id.as_str()) {
                return invalid(format!("part id {:?} is empty or used twice", part.id));
            }
            if !source_ids.contains(part.source.as_str()) {
                return invalid(format!(
                    "part {:?} names the unknown source {:?}",
                    part.id, part.source
                ));
            }
            if !is_model_path(&part.file) {
                return invalid(format!(
                    "part {:?}: {:?} is not a relative path to a .glb or .gltf file",
                    part.id, part.file
                ));
            }
            for (name, value) in [
                ("scale", part.scale),
                ("width_m", part.width_m),
                ("depth_m", part.depth_m),
                ("height_m", part.height_m),
            ] {
                if !(value.is_finite() && value > 0.0) {
                    return invalid(format!(
                        "part {:?}: {name} must be greater than zero",
                        part.id
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Whether `file` stays inside the directory of the part set and names a
/// glTF file.
fn is_model_path(file: &str) -> bool {
    let is_model = [".glb", ".gltf"]
        .iter()
        .any(|ending| file.len() > ending.len() && file.ends_with(ending));
    is_model
        && !file.contains(['\\', ':'])
        && file
            .split('/')
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

/// Why a part set could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartSetError {
    /// The file could not be read.
    Io(String),
    /// The text is not RON, or not the shape of a part set.
    Syntax(String),
    /// The text was read, but its contents are not acceptable.
    Invalid(String),
}

impl fmt::Display for PartSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(what) => write!(f, "cannot read the part set: {what}"),
            Self::Syntax(what) => write!(f, "the part set is not well formed: {what}"),
            Self::Invalid(what) => write!(f, "the part set is not valid: {what}"),
        }
    }
}

impl std::error::Error for PartSetError {}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../tests/data/sample.ron");

    #[test]
    fn reads_the_sample() {
        let set = PartSet::from_ron(SAMPLE).unwrap();
        assert_eq!(set.name, "sample");
        assert_eq!(set.version, 1);
        assert_eq!(set.parts.len(), 3);

        let house = set.part("house-a").unwrap();
        assert_eq!(house.kind, PartKind::House);
        assert_eq!(house.scale, 6.0);
        assert_eq!(
            (house.width_m, house.depth_m, house.height_m),
            (9.0, 7.5, 6.5)
        );
        assert_eq!(set.source(&house.source).unwrap().license.spdx(), "CC0-1.0");

        // Scale and front have defaults.
        let pine = set.part("pine").unwrap();
        assert_eq!(pine.scale, 1.0);
        assert_eq!(pine.front, Front::PlusZ);
        assert_eq!(set.source(&pine.source).unwrap().license, License::Project);
    }

    #[test]
    fn lists_a_kind_in_file_order() {
        let set = PartSet::from_ron(SAMPLE).unwrap();
        let houses: Vec<&str> = set
            .parts_of(PartKind::House)
            .map(|part| part.id.as_str())
            .collect();
        assert_eq!(houses, ["house-a", "house-b"]);
        assert_eq!(set.parts_of(PartKind::Rock).count(), 0);
    }

    #[test]
    fn loads_from_a_file() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/sample.ron");
        assert_eq!(
            PartSet::load(&path).unwrap(),
            PartSet::from_ron(SAMPLE).unwrap()
        );
        assert!(matches!(
            PartSet::load(&path.with_extension("missing")),
            Err(PartSetError::Io(_))
        ));
    }

    /// The sample with one piece of text replaced.
    fn changed(from: &str, to: &str) -> Result<PartSet, PartSetError> {
        assert!(SAMPLE.contains(from), "the sample has no {from:?}");
        PartSet::from_ron(&SAMPLE.replacen(from, to, 1))
    }

    #[test]
    fn rejects_text_of_the_wrong_shape() {
        assert!(matches!(
            PartSet::from_ron("not ron"),
            Err(PartSetError::Syntax(_))
        ));
        // An unknown kind, an unknown field, and a license that is not allowed.
        assert!(matches!(
            changed("kind: Conifer", "kind: Castle"),
            Err(PartSetError::Syntax(_))
        ));
        assert!(matches!(
            changed("version: 1,", "version: 1, colour: 3,"),
            Err(PartSetError::Syntax(_))
        ));
        assert!(matches!(
            changed("license: Cc0", "license: CcBySa4"),
            Err(PartSetError::Syntax(_))
        ));
    }

    #[test]
    fn rejects_contents_that_do_not_fit_together() {
        let cases = [
            ("id: \"house-b\"", "id: \"house-a\""),
            // No line breaks in these: the sample may be checked out with
            // either kind of line ending.
            ("source: \"own\"", "source: \"elsewhere\""),
            ("author: \"Nobody\"", "author: \" \""),
            ("height_m: 12.0", "height_m: 0.0"),
            ("scale: 6.0", "scale: -1.0"),
            ("width_m: 9.0", "width_m: inf"),
            ("town-kit/house-a.glb", "../house-a.glb"),
            ("town-kit/house-a.glb", "/town-kit/house-a.glb"),
            ("town-kit/house-a.glb", "town-kit\\\\house-a.glb"),
            ("town-kit/house-a.glb", "town-kit/house-a.fbx"),
        ];
        for (from, to) in cases {
            let result = changed(from, to);
            assert!(
                matches!(result, Err(PartSetError::Invalid(_))),
                "{to:?} gave {result:?}"
            );
        }
    }

    #[test]
    fn an_empty_set_is_valid() {
        let set =
            PartSet::from_ron("(name: \"none\", version: 1, sources: [], parts: [])").unwrap();
        assert!(set.parts.is_empty());
    }
}
