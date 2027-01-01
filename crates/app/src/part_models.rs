//! The models of the bundled part set: trees and buildings.
//!
//! The models are read once, outside Bevy, into plain meshes with a colour
//! per vertex (see `ekagen_parts`). The world view draws them as instances.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use bevy::log::{info, warn};
use ekagen_osm_extract::BuildingClass;
use ekagen_parts::{Front, PartKind, PartMesh, PartSet};
use ekagen_worldgen::{BuildingPart, PropKind, TreeColors};

use crate::paths;

/// The part set bundled with the application, relative to the assets.
const PART_SET: &str = "parts/generic";

/// One tree model.
pub struct TreeModel {
    pub mesh: PartMesh,
    /// The height of the model, in metres. A tree of another height is the
    /// model scaled.
    pub height_m: f32,
}

/// The tree models, by kind, in the order of the part set.
pub struct TreeModels {
    pub conifers: Vec<TreeModel>,
    pub broadleaves: Vec<TreeModel>,
}

impl TreeModels {
    /// Reads the tree models of the part set in `directory`.
    pub fn load(directory: &Path) -> Result<Self, String> {
        let set =
            PartSet::load(&directory.join("partset.ron")).map_err(|error| error.to_string())?;
        let of_kind = |kind: PartKind| -> Result<Vec<TreeModel>, String> {
            set.parts_of(kind)
                .map(|part| {
                    let mesh = set
                        .load_mesh(directory, part)
                        .map_err(|error| error.to_string())?;
                    let height_m = mesh.bounds().1[1];
                    if height_m <= 0.0 {
                        return Err(format!("the part {} has no height", part.id));
                    }
                    Ok(TreeModel { mesh, height_m })
                })
                .collect()
        };
        let models = Self {
            conifers: of_kind(PartKind::Conifer)?,
            broadleaves: of_kind(PartKind::Broadleaf)?,
        };
        if models.conifers.is_empty() && models.broadleaves.is_empty() {
            return Err("the part set has no trees".to_owned());
        }
        Ok(models)
    }

    /// The models bundled with the application, read on first use. `None`
    /// if they cannot be read; trees are then drawn as simple shapes.
    pub fn bundled() -> Option<Arc<TreeModels>> {
        static BUNDLED: OnceLock<Option<Arc<TreeModels>>> = OnceLock::new();
        BUNDLED
            .get_or_init(|| {
                let Some(root) = paths::asset_root() else {
                    warn!("the assets were not found; trees are drawn as simple shapes");
                    return None;
                };
                match Self::load(&root.join(PART_SET)) {
                    Ok(models) => {
                        info!(
                            "tree models: {} conifer(s), {} broadleaved, from {}",
                            models.conifers.len(),
                            models.broadleaves.len(),
                            root.join(PART_SET).display()
                        );
                        Some(Arc::new(models))
                    }
                    Err(error) => {
                        warn!("tree models not loaded, trees are drawn as simple shapes: {error}");
                        None
                    }
                }
            })
            .clone()
    }

    /// The models for a conifer or a broadleaved tree. If the part set has
    /// none of that kind, the other kind stands in.
    pub fn of(&self, conifer: bool) -> &[TreeModel] {
        let (wanted, other) = if conifer {
            (&self.conifers, &self.broadleaves)
        } else {
            (&self.broadleaves, &self.conifers)
        };
        if wanted.is_empty() { other } else { wanted }
    }

    /// Colours for the simple shapes that stand in for these models far
    /// away: the average of the models' crowns and trunks.
    pub fn colors(&self) -> TreeColors {
        let fallback = TreeColors::default();
        let all: Vec<&TreeModel> = self.conifers.iter().chain(&self.broadleaves).collect();
        let crown = |models: &[TreeModel], otherwise: [f64; 3]| {
            average(models.iter(), Part::Crown).unwrap_or(otherwise)
        };
        TreeColors {
            trunk: average(all.into_iter(), Part::Trunk).unwrap_or(fallback.trunk),
            conifer: crown(self.of(true), fallback.conifer),
            broadleaf: crown(self.of(false), fallback.broadleaf),
        }
    }
}

/// One building model.
pub struct BuildingModel {
    pub mesh: PartMesh,
    /// What world generation needs to know about the part.
    pub part: BuildingPart,
    pub front: Front,
    /// The middle of the model's base (x, z), in metres. Not every model
    /// is centred on its origin.
    pub center: [f32; 2],
}

/// The building models, in the order of the part set. World generation
/// refers to them by their position in this order.
pub struct BuildingModels {
    pub models: Vec<BuildingModel>,
}

impl BuildingModels {
    /// Reads the building models of the part set in `directory`.
    pub fn load(directory: &Path) -> Result<Self, String> {
        let set =
            PartSet::load(&directory.join("partset.ron")).map_err(|error| error.to_string())?;
        let mut models = Vec::new();
        for part in &set.parts {
            let class = match part.kind {
                PartKind::House => BuildingClass::House,
                PartKind::Apartments => BuildingClass::Apartments,
                PartKind::Shop => BuildingClass::Shop,
                PartKind::Office => BuildingClass::Office,
                PartKind::Industrial => BuildingClass::Industrial,
                // Hospitals are kept for buildings the map data says are
                // hospitals, which are not told apart yet.
                PartKind::Hospital
                | PartKind::Conifer
                | PartKind::Broadleaf
                | PartKind::Shrub
                | PartKind::Rock
                | PartKind::Boat
                | PartKind::Ship
                | PartKind::Locomotive
                | PartKind::Wagon
                | PartKind::RailcarHead
                | PartKind::Railcar
                | PartKind::Tram => {
                    continue;
                }
            };
            let mesh = set
                .load_mesh(directory, part)
                .map_err(|error| error.to_string())?;
            let (low, high) = mesh.bounds();
            // The colours of the block that stands in for the model far
            // away: its walls are what faces sideways, its roof what faces
            // up in the upper half.
            let walls = mean_color(&mesh, |_, normal| normal[1].abs() < 0.5);
            let roof = mean_color(&mesh, |position, normal| {
                normal[1] >= 0.5 && position[1] >= high[1] / 2.0
            });
            models.push(BuildingModel {
                part: BuildingPart {
                    class,
                    width_m: f64::from(part.width_m),
                    depth_m: f64::from(part.depth_m),
                    height_m: f64::from(part.height_m),
                    wall: walls.unwrap_or([0.7, 0.7, 0.7]),
                    roof: roof.or(walls).unwrap_or([0.3, 0.3, 0.3]),
                },
                mesh,
                front: part.front,
                center: [(low[0] + high[0]) / 2.0, (low[2] + high[2]) / 2.0],
            });
        }
        Ok(Self { models })
    }

    /// The models bundled with the application, read on first use. `None`
    /// if they cannot be read; every building is then an extruded outline.
    pub fn bundled() -> Option<Arc<BuildingModels>> {
        static BUNDLED: OnceLock<Option<Arc<BuildingModels>>> = OnceLock::new();
        BUNDLED
            .get_or_init(|| {
                let root = paths::asset_root()?;
                match Self::load(&root.join(PART_SET)) {
                    Ok(models) => {
                        info!("building models: {}", models.models.len());
                        Some(Arc::new(models))
                    }
                    Err(error) => {
                        warn!("building models not loaded, buildings are plain blocks: {error}");
                        None
                    }
                }
            })
            .clone()
    }

    /// The parts, for world generation.
    pub fn parts(&self) -> Vec<BuildingPart> {
        self.models.iter().map(|model| model.part).collect()
    }
}

/// One model of a prop: something that stands about for the fun of it.
pub struct PropModel {
    pub mesh: PartMesh,
    /// The middle of the model's base (x, z), in metres.
    pub center: [f32; 2],
}

/// The prop models by kind, each kind in the order of the part set.
pub struct PropModels {
    pub by_kind: std::collections::BTreeMap<PropKind, Vec<PropModel>>,
}

impl PropModels {
    /// Reads the prop models of the part set in `directory`.
    pub fn load(directory: &Path) -> Result<Self, String> {
        let set =
            PartSet::load(&directory.join("partset.ron")).map_err(|error| error.to_string())?;
        let mut by_kind: std::collections::BTreeMap<PropKind, Vec<PropModel>> = Default::default();
        for part in &set.parts {
            let kind = match part.kind {
                PartKind::Boat => PropKind::Boat,
                PartKind::Ship => PropKind::Ship,
                PartKind::Locomotive => PropKind::Locomotive,
                PartKind::Wagon => PropKind::Wagon,
                PartKind::RailcarHead => PropKind::RailcarHead,
                PartKind::Railcar => PropKind::Railcar,
                PartKind::Tram => PropKind::Tram,
                _ => continue,
            };
            let mesh = set
                .load_mesh(directory, part)
                .map_err(|error| error.to_string())?;
            let (low, high) = mesh.bounds();
            by_kind.entry(kind).or_default().push(PropModel {
                mesh,
                center: [(low[0] + high[0]) / 2.0, (low[2] + high[2]) / 2.0],
            });
        }
        Ok(Self { by_kind })
    }

    /// The models bundled with the application, read on first use. `None`
    /// if they cannot be read; there are then no props.
    pub fn bundled() -> Option<Arc<PropModels>> {
        static BUNDLED: OnceLock<Option<Arc<PropModels>>> = OnceLock::new();
        BUNDLED
            .get_or_init(|| {
                let root = paths::asset_root()?;
                match Self::load(&root.join(PART_SET)) {
                    Ok(models) => {
                        let count: usize = models.by_kind.values().map(Vec::len).sum();
                        info!("prop models: {count}");
                        Some(Arc::new(models))
                    }
                    Err(error) => {
                        warn!("prop models not loaded, there will be no boats: {error}");
                        None
                    }
                }
            })
            .clone()
    }
}

/// The average colour of the vertices of a mesh that `wanted` picks by
/// position and normal.
fn mean_color(mesh: &PartMesh, wanted: impl Fn([f32; 3], [f32; 3]) -> bool) -> Option<[f32; 3]> {
    let mut sum = [0.0f32; 3];
    let mut count = 0.0f32;
    for ((position, normal), color) in mesh.positions.iter().zip(&mesh.normals).zip(&mesh.colors) {
        if wanted(*position, *normal) {
            for channel in 0..3 {
                sum[channel] += color[channel];
            }
            count += 1.0;
        }
    }
    (count > 0.0).then(|| sum.map(|value| value / count))
}

/// A part of a tree model, told by where its vertices are.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// The upper half.
    Crown,
    /// The lowest quarter, close to the axis.
    Trunk,
}

/// The average colour of the vertices of one part of some models.
fn average<'a>(models: impl Iterator<Item = &'a TreeModel>, part: Part) -> Option<[f64; 3]> {
    let mut sum = [0.0; 3];
    let mut count = 0.0;
    for model in models {
        let (low, high) = model.mesh.bounds();
        let reach = low[0].abs().max(high[0]).max(low[2].abs()).max(high[2]);
        for (position, color) in model.mesh.positions.iter().zip(&model.mesh.colors) {
            let share = position[1] / model.height_m;
            let from_axis = position[0].hypot(position[2]);
            let wanted = match part {
                Part::Crown => share >= 0.5,
                Part::Trunk => (0.0..=0.25).contains(&share) && from_axis <= 0.25 * reach,
            };
            if wanted {
                for channel in 0..3 {
                    sum[channel] += f64::from(color[channel]);
                }
                count += 1.0;
            }
        }
    }
    (count > 0.0).then(|| sum.map(|value| value / count))
}

#[cfg(test)]
pub mod test_support {
    use super::*;

    /// The bundled building models, found from the source tree.
    pub fn bundled_buildings() -> Arc<BuildingModels> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets")
            .join(PART_SET);
        Arc::new(BuildingModels::load(&directory).expect("the bundled part set loads"))
    }

    /// The bundled prop models, found from the source tree.
    pub fn bundled_props() -> Arc<PropModels> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets")
            .join(PART_SET);
        Arc::new(PropModels::load(&directory).expect("the bundled part set loads"))
    }

    /// The bundled models, found from the source tree.
    pub fn bundled_models() -> Arc<TreeModels> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets")
            .join(PART_SET);
        Arc::new(TreeModels::load(&directory).expect("the bundled part set loads"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_trees_load() {
        let models = test_support::bundled_models();
        assert!(models.conifers.len() >= 5);
        assert!(models.broadleaves.len() >= 5);
        for model in models.conifers.iter().chain(&models.broadleaves) {
            assert!(
                (4.0..20.0).contains(&model.height_m),
                "{} m",
                model.height_m
            );
        }
    }

    #[test]
    fn the_far_colours_come_from_the_models() {
        let colors = test_support::bundled_models().colors();
        // Crowns are greener than they are red; trunks are redder than
        // they are blue. Loose, so that other models pass too.
        assert!(colors.conifer[1] > colors.conifer[0]);
        assert!(colors.broadleaf[1] > colors.broadleaf[0]);
        assert!(colors.trunk[0] > colors.trunk[2]);
        assert_ne!(colors, TreeColors::default());
    }

    #[test]
    fn the_bundled_buildings_load() {
        let models = test_support::bundled_buildings();
        assert_eq!(models.models.len(), 59);
        assert_eq!(models.parts().len(), 59);
        for class in [
            BuildingClass::House,
            BuildingClass::Apartments,
            BuildingClass::Shop,
            BuildingClass::Office,
            BuildingClass::Industrial,
        ] {
            assert!(models.parts().iter().any(|part| part.class == class));
        }
        // Some models are not centred on their origin, and the centre
        // found accounts for it.
        assert!(
            models
                .models
                .iter()
                .any(|model| model.center[0].abs() > 1.0)
        );
        for model in &models.models {
            let (low, high) = model.mesh.bounds();
            assert!((high[0] - model.center[0] - (model.center[0] - low[0])).abs() < 1e-3);
        }
        // The colours for the distant blocks are colours, not defaults.
        for part in models.parts() {
            for channel in part.wall.into_iter().chain(part.roof) {
                assert!((0.0..=1.0).contains(&channel));
            }
        }
        let roofs: std::collections::BTreeSet<[u32; 3]> = models
            .parts()
            .iter()
            .map(|part| part.roof.map(|channel| (channel * 100.0) as u32))
            .collect();
        assert!(roofs.len() > 5, "the roofs are all alike");
        assert!(BuildingModels::load(Path::new("/nonexistent")).is_err());
    }

    #[test]
    fn the_bundled_props_load() {
        let models = test_support::bundled_props();
        assert_eq!(models.by_kind[&PropKind::Boat].len(), 25);
        assert_eq!(models.by_kind[&PropKind::Ship].len(), 8);
        assert_eq!(models.by_kind[&PropKind::Locomotive].len(), 6);
        assert_eq!(models.by_kind[&PropKind::Wagon].len(), 14);
        // Six sets of railcars: a leading car and two that follow it.
        assert_eq!(models.by_kind[&PropKind::RailcarHead].len(), 6);
        assert_eq!(models.by_kind[&PropKind::Railcar].len(), 12);
        assert_eq!(models.by_kind[&PropKind::Tram].len(), 3);
        // The cars of a train are a fixed distance apart, so every model
        // must be a little shorter than that.
        for kind in [
            PropKind::Locomotive,
            PropKind::Wagon,
            PropKind::RailcarHead,
            PropKind::Railcar,
            PropKind::Tram,
        ] {
            for model in &models.by_kind[&kind] {
                let (low, high) = model.mesh.bounds();
                let length = high[2] - low[2];
                assert!((8.0..10.4).contains(&length), "a car {length} m long");
            }
        }
        assert!(PropModels::load(Path::new("/nonexistent")).is_err());
    }

    #[test]
    fn a_missing_part_set_is_an_error() {
        assert!(TreeModels::load(Path::new("/nonexistent")).is_err());
    }
}
