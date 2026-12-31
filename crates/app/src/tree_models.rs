//! The tree models of the bundled part set.
//!
//! The models are read once, outside Bevy, into plain meshes with a colour
//! per vertex (see `ekagen_parts`). The world view draws them as instances
//! close to the rider.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use bevy::log::{info, warn};
use ekagen_parts::{PartKind, PartMesh, PartSet};
use ekagen_worldgen::TreeColors;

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
    fn a_missing_part_set_is_an_error() {
        assert!(TreeModels::load(Path::new("/nonexistent")).is_err());
    }
}
