//! Drawing the 3D world around the rider.
//!
//! # How positions reach the screen
//!
//! The world is far too big for single-precision coordinates: 100 km from
//! the origin, a 32-bit float is only accurate to about a centimetre, and
//! the picture would shake. So the camera never moves. It stays at the
//! origin of the rendered scene, and every frame each piece of the world is
//! placed at its position *relative to the camera*, with that subtraction
//! done in double precision (spec 5.2).
//!
//! # Loading
//!
//! Everything is built in square chunks on background threads as the rider
//! approaches, and removed once it is far behind, so that neither memory
//! nor frame time grows with the length of the route (spec 5.8). No road
//! is built from the route: roads come from the map data (spec D-61).
//!
//! Trees are drawn close to the rider only, and thinned out with distance
//! (spec 5.5). Beyond that a forest is just dark ground. The nearest trees
//! are instances of the models of the part set: each tree is an entity that
//! shares its mesh with every other tree of the same model, which the
//! renderer draws in one batch (spec 5.8). Farther away, the trees of a
//! chunk are one mesh of simple shapes.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use bevy::asset::RenderAssetUsages;
use bevy::diagnostic::DiagnosticsStore;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use bevy::render::render_resource::Face;
use ekagen_parts::{Front, PartMesh};
use ekagen_worldgen::{
    BuildingChunk as BuildingPlan, BuildingDetail, BuildingPlacement, ChunkId, MeshData, PropKind,
    PropPlacement, TreePlacement, World, WorldPoint,
};

use crate::part_models::{BuildingModels, PropModels, TreeModels};
use crate::ride_screen::{RideSystems, RideView};

/// The height of the rider's eyes above the road, in metres.
const EYE_HEIGHT_M: f64 = 1.5;
/// How far ahead along the road the camera looks, in metres. Looking at a
/// point ahead rather than straight along the current segment keeps the
/// view steady through bends.
const LOOK_AHEAD_M: f64 = 20.0;
/// The colour of the sky and of the haze that hides the edge of the world.
const SKY: Color = Color::srgb(0.58, 0.74, 0.90);
/// How many chunks may be waiting to be built at once.
const MAX_PENDING_CHUNKS: usize = 24;
/// A frame counts as slow, and is noted in the log, if it takes this many
/// times as long as recent frames and at least `SLOW_FRAME_MIN_S`.
const SLOW_FRAME_FACTOR: f64 = 2.5;
const SLOW_FRAME_MIN_S: f64 = 0.025;
/// How far away trees are drawn at each level of detail, in metres,
/// nearest first. Level 0 draws every tree; see
/// `ekagen_worldgen::vegetation::TREE_DENSITIES`. Beyond the last distance
/// no trees are drawn.
const TREE_LEVEL_DISTANCES_M: [f64; 4] = [250.0, 600.0, 1100.0, 2000.0];

/// How far buildings are drawn, in metres, if the draw distance is not
/// shorter. Beyond it a town is only the colour of its ground.
const BUILDING_RANGE_M: f64 = 2000.0;

/// How far buildings are drawn in full, in metres: parts as models, and
/// windows on the rest. Farther away every building is a plain block.
const BUILDING_DETAIL_RANGE_M: f64 = 350.0;

/// How far props (boats and the like) are drawn, in metres, if the draw
/// distance is not shorter.
const PROP_RANGE_M: f64 = 2000.0;

/// For how long after the world view did something a slow frame is put
/// down to it, in seconds. What is put on screen in one frame reaches the
/// GPU in the frames after it.
const RECENT_WORK_S: f64 = 0.5;

pub struct WorldViewPlugin;

impl Plugin for WorldViewPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(ClearColor(SKY))
            .init_resource::<DrawDistance>()
            .init_resource::<FrameWork>()
            .init_resource::<TreeModelSet>()
            .init_resource::<TreeModelRange>()
            .init_resource::<BuildingModelSet>()
            .init_resource::<Layers>()
            .init_resource::<LookOffset>()
            .init_resource::<PropModelSet>()
            .init_resource::<FrameStats>()
            .init_resource::<Experiments>()
            .add_systems(Startup, spawn_camera_and_light)
            .add_systems(
                Update,
                (
                    start_world,
                    change_draw_distance,
                    change_tree_model_range,
                    switch_experiments,
                    request_chunks,
                    receive_chunks,
                    turn_the_view,
                    place_everything,
                    switch_layers,
                    note_slow_frames,
                    note_frame_rate,
                )
                    .chain()
                    .after(RideSystems),
            );
    }
}

/// How far the terrain is drawn (spec 5.9). The three steps stand in for
/// the low, standard and high quality settings until those exist.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct DrawDistance {
    pub metres: f64,
}

impl DrawDistance {
    const LOW: f64 = 1000.0;
    const STANDARD: f64 = 2000.0;
    const HIGH: f64 = 3500.0;
}

impl Default for DrawDistance {
    fn default() -> Self {
        Self {
            metres: Self::STANDARD,
        }
    }
}

/// The tree models to draw near the rider. Without any, all trees are
/// simple shapes.
#[derive(Resource, Default)]
pub struct TreeModelSet(pub Option<Arc<TreeModels>>);

/// The building models. Without any, every building is an extruded
/// outline. They must be the models whose parts the world was generated
/// with: placements refer to them by position.
#[derive(Resource, Default)]
pub struct BuildingModelSet(pub Option<Arc<BuildingModels>>);

/// The prop models. Without any, there are no props.
#[derive(Resource, Default)]
pub struct PropModelSet(pub Option<Arc<PropModels>>);

/// The props of a chunk that are on screen: the parent of one entity per
/// prop.
#[derive(Component)]
struct PropChunk;

/// One prop. A child of its [`PropChunk`].
#[derive(Component)]
struct Prop;

/// The meshes of the prop models, by kind, with the middle of each
/// model's base (x, z) in metres.
struct PropMeshes {
    by_kind: std::collections::BTreeMap<PropKind, Vec<(Handle<Mesh>, [f32; 2])>>,
    material: Handle<StandardMaterial>,
}

impl PropMeshes {
    /// The mesh for a prop and where to put it, relative to the origin of
    /// its chunk.
    fn place(&self, prop: &PropPlacement) -> Option<(Handle<Mesh>, Transform)> {
        let models = self.by_kind.get(&prop.kind)?;
        let (mesh, center) = models.get(model_index(prop.kind, prop.variant, models.len())?)?;
        let rotation = Quat::from_rotation_y(prop.yaw);
        // Put the middle of the model's base, not its origin, on the spot.
        let translation =
            Vec3::from_array(prop.offset) - rotation * Vec3::new(center[0], 0.0, center[1]);
        Some((
            mesh.clone(),
            Transform {
                translation,
                rotation,
                scale: Vec3::ONE,
            },
        ))
    }
}

/// Which of the `count` models of a kind a prop with this `variant` is
/// drawn with, or `None` if there is none.
///
/// Railcars come in sets: a leading car and the two cars that follow it.
/// The variant of a car of a set is twice the number of its set, plus
/// which of the two following cars it is; the leading car of a set goes
/// with the following cars at twice its position and the one after.
fn model_index(kind: PropKind, variant: u32, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let set = (variant / 2) as usize;
    Some(match kind {
        PropKind::RailcarHead => set % count,
        PropKind::Railcar if count >= 2 => (set % (count / 2)) * 2 + (variant % 2) as usize,
        _ => variant as usize % count,
    })
}

/// How far the rider's gaze is turned away from the road ahead, in
/// radians: `yaw` to the left, `pitch` upwards. W, A, S and D turn it, to
/// look at what stands beside the road; R looks ahead again.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Default)]
pub struct LookOffset {
    pub yaw: f32,
    pub pitch: f32,
}

/// How fast the keys turn the view, in radians per second.
const LOOK_RATE: f32 = 1.2;
/// How far up or down the view may point, in radians from level.
const LOOK_PITCH_LIMIT: f32 = 1.45;

/// The gaze after the keys have had their say: `left` and `up` are 1, 0
/// or -1 for the keys held, `dt_s` the time since the last frame.
fn look_after(look: LookOffset, left: f32, up: f32, dt_s: f32) -> LookOffset {
    let step = LOOK_RATE * dt_s.clamp(0.0, 0.25);
    let turn = std::f32::consts::TAU;
    LookOffset {
        // All the way round and on: keep the angle within one turn.
        yaw: (look.yaw + left * step).rem_euclid(turn),
        pitch: (look.pitch + up * step).clamp(-2.0 * LOOK_PITCH_LIMIT, 2.0 * LOOK_PITCH_LIMIT),
    }
}

/// The camera's rotation when looking along `direction`, turned by
/// `look`. The view never points more than [`LOOK_PITCH_LIMIT`] from
/// level, so it cannot tip over backwards.
fn look_rotation(direction: Vec3, look: LookOffset) -> Quat {
    let direction = direction.normalize_or(Vec3::NEG_Z);
    // The camera looks along -z; a positive yaw turns it to the left.
    let yaw = (-direction.x).atan2(-direction.z) + look.yaw;
    let pitch = (direction.y.clamp(-1.0, 1.0).asin() + look.pitch)
        .clamp(-LOOK_PITCH_LIMIT, LOOK_PITCH_LIMIT);
    Quat::from_euler(EulerRot::YXZ, yaw, pitch, 0.0)
}

/// W and S turn the view up and down, A and D left and right; R looks
/// ahead again.
fn turn_the_view(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    mut look: ResMut<LookOffset>,
) {
    if keys.just_pressed(KeyCode::KeyR) {
        *look = LookOffset::default();
        return;
    }
    let held = |key: KeyCode| f32::from(u8::from(keys.pressed(key)));
    let left = held(KeyCode::KeyA) - held(KeyCode::KeyD);
    let up = held(KeyCode::KeyW) - held(KeyCode::KeyS);
    if left != 0.0 || up != 0.0 {
        *look = look_after(*look, left, up, time.delta_secs());
    }
}

/// Which kinds of things are drawn. Switching one off shows, on a test
/// machine, what it costs (F9: buildings, F10: trees).
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layers {
    pub buildings: bool,
    pub trees: bool,
}

impl Default for Layers {
    fn default() -> Self {
        Self {
            buildings: true,
            trees: true,
        }
    }
}

/// Ways of drawing to compare on a test machine, to find out what the
/// frame rate depends on. The picture is the same either way, except for
/// the smoothness of edges (F4) and for models made of single sheets
/// (F11). What proves faster becomes the way it is done, or part of the
/// quality settings (spec 5.9).
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Experiments {
    /// F4: smooth edges with four samples per pixel (Bevy's default).
    pub msaa: bool,
    /// F8: draw the building parts of a chunk as one mesh instead of one
    /// entity per part.
    pub merged_buildings: bool,
    /// F11: do not draw the faces of models that point away from the
    /// viewer.
    pub cull_back_faces: bool,
}

impl Default for Experiments {
    fn default() -> Self {
        Self {
            msaa: true,
            merged_buildings: false,
            cull_back_faces: false,
        }
    }
}

/// The building parts of a chunk drawn as one mesh, and how many they are.
/// A child of its [`BuildingChunk`].
#[derive(Component)]
struct MergedParts(usize);

/// Frame times gathered for the periodic note in the log.
#[derive(Resource, Default)]
struct FrameStats {
    frames: u32,
    seconds: f64,
    slowest_s: f64,
}

/// How often the frame rate is noted in the log, in seconds.
const FRAME_RATE_NOTE_S: f64 = 10.0;

/// How far trees are drawn as models: the number of levels of detail,
/// counted from the nearest, whose trees are models (see
/// [`TREE_LEVEL_DISTANCES_M`]). Beyond them trees are simple shapes. This
/// will become part of the quality settings (spec 5.9).
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeModelRange {
    pub levels: usize,
}

impl TreeModelRange {
    /// The distance up to which trees are models, in metres.
    pub fn metres(self) -> f64 {
        match self.levels {
            0 => 0.0,
            levels => TREE_LEVEL_DISTANCES_M[levels.min(TREE_LEVEL_DISTANCES_M.len()) - 1],
        }
    }
}

impl Default for TreeModelRange {
    fn default() -> Self {
        Self { levels: 3 }
    }
}

/// Where in the world an entity belongs. Its `Transform` is derived from
/// this every frame.
#[derive(Component)]
struct WorldAnchor(WorldPoint);

/// The sea surface, which follows the rider around.
#[derive(Component)]
struct Sea;

/// A terrain chunk that is on screen.
#[derive(Component)]
struct TerrainChunk;

/// The trees of a chunk that are on screen: one mesh of simple shapes, or
/// the parent of one entity per tree.
#[derive(Component)]
struct TreeChunk;

/// The buildings of a chunk that are on screen: the parent of one entity
/// per building part and of the mesh of the extruded buildings.
#[derive(Component)]
struct BuildingChunk;

/// One building drawn as a part. A child of its [`BuildingChunk`].
#[derive(Component)]
struct PartBuilding;

/// One tree drawn as a model. A child of its [`TreeChunk`].
#[derive(Component)]
struct ModelTree;

/// Something for a background thread to build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Terrain(ChunkId),
    /// The trees of a chunk at a level of detail, as models or as one mesh
    /// of simple shapes.
    Trees(ChunkId, usize, bool),
    /// The buildings of a chunk, with the parts as one mesh or not.
    Buildings(ChunkId, BuildingDetail, bool),
    Props(ChunkId),
}

/// What a background thread built.
struct Built {
    job: Job,
    product: Product,
}

/// The origin of a chunk and what to draw there, or `None` if there was
/// nothing to draw (a chunk without trees).
enum Product {
    Mesh(Option<(WorldPoint, MeshData)>),
    /// Trees to draw as models.
    Trees(Option<(WorldPoint, Vec<TreePlacement>)>),
    /// The buildings of a chunk and, if the parts are drawn as one mesh,
    /// that mesh and the number of parts in it. The plan then has no
    /// placements left.
    Buildings(Option<BuildingPlan>, Option<(MeshData, usize)>),
    /// The props of a chunk and the meshes that lie on its ground (the
    /// other roads, the railway track), relative to the same origin.
    /// `None` if the chunk has none of them.
    Props(Option<(WorldPoint, Vec<PropPlacement>, Vec<MeshData>)>),
}

/// The meshes of the building models, in the order world generation
/// refers to them.
struct BuildingMeshes {
    models: Vec<BuildingMesh>,
    material: Handle<StandardMaterial>,
}

struct BuildingMesh {
    mesh: Handle<Mesh>,
    front: Front,
    /// The middle of the model's base (x, z), in metres.
    center: [f32; 2],
}

impl BuildingMeshes {
    /// The mesh for a placement and where to put it, relative to the
    /// origin of its chunk.
    fn place(&self, placement: &BuildingPlacement) -> Option<(Handle<Mesh>, Transform)> {
        let model = self.models.get(placement.part)?;
        Some((
            model.mesh.clone(),
            part_transform(model.front, model.center, placement),
        ))
    }
}

/// Where to put a building model, relative to the origin of its chunk:
/// `front` is the way the model faces and `center` the middle of its base
/// (x, z), in metres.
fn part_transform(front: Front, center: [f32; 2], placement: &BuildingPlacement) -> Transform {
    // The placement is for a model whose front faces +z and whose width is
    // along x. Other models are turned to match.
    let (turn, across_is_x) = match front {
        Front::PlusZ => (0.0, true),
        Front::MinusZ => (std::f32::consts::PI, true),
        Front::PlusX => (-std::f32::consts::FRAC_PI_2, false),
        Front::MinusX => (std::f32::consts::FRAC_PI_2, false),
    };
    let scale = if across_is_x {
        Vec3::new(
            placement.scale_width,
            placement.scale_height,
            placement.scale_depth,
        )
    } else {
        Vec3::new(
            placement.scale_depth,
            placement.scale_height,
            placement.scale_width,
        )
    };
    let rotation = Quat::from_rotation_y(placement.yaw + turn);
    // Put the middle of the model's base, not its origin, on the spot.
    let center = Vec3::new(center[0], 0.0, center[1]);
    let translation = Vec3::from_array(placement.offset) - rotation * (scale * center);
    Transform {
        translation,
        rotation,
        scale,
    }
}

/// All the building parts of a chunk as one mesh, relative to the origin
/// of the chunk, and how many parts went into it. `None` if there are
/// none. The picture is the same as with one entity per part.
fn merge_parts(
    models: &BuildingModels,
    placements: &[BuildingPlacement],
) -> Option<(MeshData, usize)> {
    let mut merged = MeshData::default();
    let mut parts = 0;
    for placement in placements {
        let Some(model) = models.models.get(placement.part) else {
            continue;
        };
        let transform = part_transform(model.front, model.center, placement);
        let first = merged.positions.len() as u32;
        merged
            .positions
            .extend(model.mesh.positions.iter().map(|position| {
                transform
                    .transform_point(Vec3::from_array(*position))
                    .to_array()
            }));
        // A normal is scaled by the inverse of what scales the surface.
        merged
            .normals
            .extend(model.mesh.normals.iter().map(|normal| {
                (transform.rotation * (Vec3::from_array(*normal) / transform.scale))
                    .normalize_or(Vec3::Y)
                    .to_array()
            }));
        merged.colors.extend_from_slice(&model.mesh.colors);
        merged
            .indices
            .extend(model.mesh.indices.iter().map(|index| first + index));
        parts += 1;
    }
    (parts > 0).then_some((merged, parts))
}

/// The meshes of the tree models, with the height of each model in metres.
struct TreeMeshes {
    conifers: Vec<(Handle<Mesh>, f32)>,
    broadleaves: Vec<(Handle<Mesh>, f32)>,
    material: Handle<StandardMaterial>,
}

impl TreeMeshes {
    /// The mesh for a tree and the scale that gives it the tree's height.
    fn pick(&self, tree: &TreePlacement) -> Option<(Handle<Mesh>, f32)> {
        let (wanted, other) = if tree.conifer {
            (&self.conifers, &self.broadleaves)
        } else {
            (&self.broadleaves, &self.conifers)
        };
        let models = if wanted.is_empty() { other } else { wanted };
        let (mesh, height_m) = models.get(tree.variant as usize % models.len().max(1))?;
        Some((mesh.clone(), tree.height_m / height_m))
    }
}

/// The state of the terrain and the trees around the rider.
#[derive(Resource)]
struct ChunkLoader {
    world: Arc<World>,
    /// Terrain chunks that have been asked for or are on screen.
    terrain: HashMap<ChunkId, TerrainState>,
    /// The trees of the chunks near the rider.
    trees: HashMap<ChunkId, TreeState>,
    jobs: Sender<Job>,
    results: Mutex<Receiver<Built>>,
    material: Handle<StandardMaterial>,
    /// The tree models, if there are any.
    tree_meshes: Option<TreeMeshes>,
    /// The buildings of the chunks near the rider.
    buildings: HashMap<ChunkId, BuildingState>,
    /// The building models, if there are any.
    building_meshes: Option<BuildingMeshes>,
    /// The props of the chunks near the rider: `None` while they are being
    /// worked out, then the entity, if the chunk has any props.
    props: HashMap<ChunkId, Option<Option<Entity>>>,
    /// The prop models, if there are any.
    prop_meshes: Option<PropMeshes>,
    /// The material of every model.
    part_material: Handle<StandardMaterial>,
}

/// The buildings of one chunk.
struct BuildingState {
    /// The detail on screen, whether its parts are one mesh, and its
    /// entity. The entity is `None` for a chunk without buildings.
    shown: Option<((BuildingDetail, bool), Option<Entity>)>,
    /// What has been asked for and not yet arrived.
    pending: Option<(BuildingDetail, bool)>,
}

enum TerrainState {
    Pending,
    Loaded(Entity),
}

/// The trees of one chunk.
struct TreeState {
    /// The level of detail on screen and its entity. The entity is `None`
    /// for a chunk that has no trees at that level.
    shown: Option<(usize, Option<Entity>)>,
    /// The level of detail that has been asked for and not yet arrived.
    pending: Option<usize>,
}

impl ChunkLoader {
    /// How many chunks have been requested but not yet built.
    fn pending(&self) -> usize {
        let terrain = self
            .terrain
            .values()
            .filter(|state| matches!(state, TerrainState::Pending))
            .count();
        let trees = self
            .trees
            .values()
            .filter(|state| state.pending.is_some())
            .count();
        let buildings = self
            .buildings
            .values()
            .filter(|state| state.pending.is_some())
            .count();
        let props = self.props.values().filter(|state| state.is_none()).count();
        terrain + trees + buildings + props
    }
}

/// What the world view did this frame, and how long recent frames took.
/// Used to say in the log what was going on when a frame was slow.
#[derive(Resource, Default)]
struct FrameWork {
    /// Chunks put on screen this frame.
    shown: usize,
    /// Chunks taken off screen this frame.
    removed: usize,
    /// Trees and buildings put on screen as models this frame.
    trees_shown: usize,
    /// What was done in the frames of the last [`RECENT_WORK_S`]: the time
    /// in seconds since the start, then chunks shown, chunks removed and
    /// model trees shown.
    recent: std::collections::VecDeque<(f64, usize, usize, usize)>,
    /// A running average of the frame time, in seconds.
    average_s: f64,
    /// When a slow frame was last noted, in seconds since the start.
    last_noted_s: f64,
}

/// Whether the world on screen is complete: every chunk in range is built.
/// Used to delay screenshots until there is something to see.
#[derive(Resource, Default)]
pub struct WorldReady(pub bool);

fn spawn_camera_and_light(
    mut commands: Commands,
    distance: Res<DrawDistance>,
    experiments: Res<Experiments>,
) {
    commands.spawn((
        Camera3d::default(),
        msaa(*experiments),
        Projection::Perspective(PerspectiveProjection {
            fov: 70f32.to_radians(),
            near: 0.2,
            far: 20_000.0,
            ..default()
        }),
        fog(distance.metres),
        Transform::default(),
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 9_000.0,
            ..default()
        },
        // The sun, fairly high in the south-west.
        Transform::default().looking_to(Vec3::new(0.5, -1.0, -0.35), Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight {
        brightness: 500.0,
        ..default()
    });
    commands.insert_resource(WorldReady(false));
}

/// Haze that fades the terrain into the sky before it ends.
fn fog(draw_distance_m: f64) -> DistanceFog {
    DistanceFog {
        color: SKY,
        falloff: FogFalloff::Linear {
            start: (draw_distance_m * 0.55) as f32,
            end: (draw_distance_m * 0.97) as f32,
        },
        ..default()
    }
}

fn part_to_bevy_mesh(part: &PartMesh) -> Mesh {
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, part.positions.clone())
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, part.normals.clone())
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, part.colors.clone())
    .with_inserted_indices(Indices::U32(part.indices.clone()))
}

fn to_bevy_mesh(data: MeshData) -> Mesh {
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, data.positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, data.normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, data.colors)
    .with_inserted_indices(Indices::U32(data.indices))
}

/// The level of detail for trees at a distance, or `None` if trees are not
/// drawn that far away.
fn tree_level(distance_m: f64) -> Option<usize> {
    TREE_LEVEL_DISTANCES_M
        .iter()
        .position(|&limit| distance_m <= limit)
}

/// When a ride begins: builds the road, creates the sea, and starts the
/// threads that build terrain and trees.
fn start_world(
    mut commands: Commands,
    view: Option<Res<RideView>>,
    loader: Option<Res<ChunkLoader>>,
    tree_models: Res<TreeModelSet>,
    building_models: Res<BuildingModelSet>,
    prop_models: Res<PropModelSet>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let (Some(view), None) = (view, loader) else {
        return;
    };
    let world = Arc::clone(&view.world);

    // Every part is coloured per vertex and shares this material. Models
    // are closed shapes seen from outside, but some are modelled with
    // single sheets, so both sides are drawn.
    let part_material = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: 1.0,
        reflectance: 0.1,
        double_sided: true,
        cull_mode: None,
        ..default()
    });
    let building_meshes = building_models.0.as_ref().map(|models| BuildingMeshes {
        models: models
            .models
            .iter()
            .map(|model| BuildingMesh {
                mesh: meshes.add(part_to_bevy_mesh(&model.mesh)),
                front: model.front,
                center: model.center,
            })
            .collect(),
        material: part_material.clone(),
    });
    let prop_meshes = prop_models.0.as_ref().map(|models| PropMeshes {
        by_kind: models
            .by_kind
            .iter()
            .map(|(kind, models)| {
                let uploaded = models
                    .iter()
                    .map(|model| (meshes.add(part_to_bevy_mesh(&model.mesh)), model.center))
                    .collect();
                (*kind, uploaded)
            })
            .collect(),
        material: part_material.clone(),
    });
    let tree_meshes = tree_models.0.as_ref().map(|models| {
        let mut upload = |models: &[crate::part_models::TreeModel]| {
            models
                .iter()
                .map(|model| (meshes.add(part_to_bevy_mesh(&model.mesh)), model.height_m))
                .collect::<Vec<_>>()
        };
        TreeMeshes {
            conifers: upload(&models.conifers),
            broadleaves: upload(&models.broadleaves),
            material: part_material.clone(),
        }
    });
    let model_trees = tree_meshes.is_some();

    if world.has_terrain() {
        // Terrain below sea level is under water. One large flat square
        // that follows the rider stands in for the sea; lakes and rivers
        // are coloured on the ground from the map data.
        commands.spawn((
            Sea,
            Mesh3d(meshes.add(Plane3d::default().mesh().size(60_000.0, 60_000.0))),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: Color::srgb(0.10, 0.28, 0.42),
                perceptual_roughness: 0.35,
                ..default()
            })),
            Transform::default(),
        ));
    }

    if world.has_landcover() {
        // Required wherever OpenStreetMap data is shown (spec 11).
        commands.spawn((
            Text::new("Map data © OpenStreetMap contributors"),
            TextFont {
                font_size: bevy::text::FontSize::Px(13.0),
                ..default()
            },
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(6.0),
                right: Val::Px(10.0),
                ..default()
            },
        ));
    }

    // Terrain and trees share one material: both are coloured per vertex.
    let material = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: 1.0,
        reflectance: 0.1,
        ..default()
    });
    let (jobs, job_receiver) = mpsc::channel::<Job>();
    let (result_sender, results) = mpsc::channel::<Built>();
    let job_receiver = Arc::new(Mutex::new(job_receiver));
    let workers = std::thread::available_parallelism()
        .map(|count| count.get().saturating_sub(2).clamp(1, 4))
        .unwrap_or(1);
    for worker in 0..workers {
        let world = Arc::clone(&world);
        let building_models = building_models.0.clone();
        let jobs = Arc::clone(&job_receiver);
        let results = result_sender.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("world-{worker}"))
            .spawn(move || {
                loop {
                    // Hold the lock only while taking a job, not while
                    // building.
                    let next = jobs
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .recv();
                    let Ok(job) = next else {
                        return; // The application is closing.
                    };
                    let product = match job {
                        Job::Terrain(id) => Product::Mesh(Some(world.terrain_chunk_mesh(id))),
                        Job::Trees(id, level, true) => {
                            Product::Trees(world.vegetation_chunk_trees(id, level))
                        }
                        Job::Trees(id, level, false) => {
                            Product::Mesh(world.vegetation_chunk_mesh(id, level))
                        }
                        Job::Props(id) => {
                            // Roads first, so that where a railway crosses
                            // one the track is what is seen.
                            let on_the_ground: Vec<MeshData> =
                                [world.road_chunk_mesh(id), world.rail_chunk_mesh(id)]
                                    .into_iter()
                                    .flatten()
                                    .collect();
                            let props = world.prop_chunk(id);
                            Product::Props(match props {
                                Some((origin, props)) => Some((origin, props, on_the_ground)),
                                None if !on_the_ground.is_empty() => {
                                    Some((world.scenery_origin(id), Vec::new(), on_the_ground))
                                }
                                None => None,
                            })
                        }
                        Job::Buildings(id, detail, merged) => {
                            let mut plan = world.building_chunk(id, detail);
                            let parts = match (&mut plan, &building_models) {
                                (Some(plan), Some(models)) if merged => {
                                    let parts = merge_parts(models, &plan.placements);
                                    plan.placements.clear();
                                    parts
                                }
                                _ => None,
                            };
                            Product::Buildings(plan, parts)
                        }
                    };
                    if results.send(Built { job, product }).is_err() {
                        return;
                    }
                }
            });
        if let Err(error) = spawned {
            error!("could not start a world-building thread: {error}");
        }
    }
    info!(
        "world started: {} road(s), {workers} building thread(s), terrain data: {}, map data: {}, \
         buildings: {}, tree models: {}, building models: {}",
        world.road_count(),
        if world.has_terrain() { "yes" } else { "no" },
        if world.has_landcover() { "yes" } else { "no" },
        world.building_count(),
        if model_trees { "yes" } else { "no" },
        building_meshes
            .as_ref()
            .map_or(0, |meshes| meshes.models.len())
    );
    commands.insert_resource(ChunkLoader {
        world,
        terrain: HashMap::new(),
        trees: HashMap::new(),
        jobs,
        results: Mutex::new(results),
        material,
        tree_meshes,
        buildings: HashMap::new(),
        building_meshes,
        props: HashMap::new(),
        prop_meshes,
        part_material,
    });
}

/// F1, F2 and F3 switch between the three draw distances.
fn change_draw_distance(
    keys: Res<ButtonInput<KeyCode>>,
    mut distance: ResMut<DrawDistance>,
    mut cameras: Query<&mut DistanceFog, With<Camera3d>>,
) {
    let chosen = [
        (KeyCode::F1, DrawDistance::LOW),
        (KeyCode::F2, DrawDistance::STANDARD),
        (KeyCode::F3, DrawDistance::HIGH),
    ]
    .into_iter()
    .find(|(key, _)| keys.just_pressed(*key))
    .map(|(_, metres)| metres);
    let Some(metres) = chosen else {
        return;
    };
    if metres != distance.metres {
        distance.metres = metres;
        for mut camera_fog in &mut cameras {
            *camera_fog = fog(metres);
        }
        info!("draw distance: {metres} m");
    }
}

/// F5, F6 and F7 switch how far trees are drawn as models: to the first,
/// the second or the third of the tree distances. For trying out on the
/// test machines until there are quality settings.
fn change_tree_model_range(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    mut range: ResMut<TreeModelRange>,
    loader: Option<ResMut<ChunkLoader>>,
) {
    let chosen = [(KeyCode::F5, 1), (KeyCode::F6, 2), (KeyCode::F7, 3)]
        .into_iter()
        .find(|(key, _)| keys.just_pressed(*key))
        .map(|(_, levels)| levels);
    let Some(levels) = chosen else {
        return;
    };
    if levels == range.levels {
        return;
    }
    range.levels = levels;
    info!("tree models up to {:.0} m", range.metres());
    // Take all trees off screen; they are asked for again in the new form.
    if let Some(mut loader) = loader {
        for (_, state) in loader.trees.drain() {
            if let Some((_, Some(entity))) = state.shown {
                commands.entity(entity).despawn();
            }
        }
    }
}

/// F4, F8 and F11 switch between ways of drawing (see [`Experiments`]).
fn switch_experiments(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    mut experiments: ResMut<Experiments>,
    loader: Option<Res<ChunkLoader>>,
    cameras: Query<Entity, With<Camera3d>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let on_off = |on: bool| if on { "on" } else { "off" };
    if keys.just_pressed(KeyCode::F4) {
        experiments.msaa = !experiments.msaa;
        info!("smooth edges (MSAA): {}", on_off(experiments.msaa));
        for camera in &cameras {
            commands.entity(camera).insert(msaa(*experiments));
        }
    }
    if keys.just_pressed(KeyCode::F8) {
        // Chunks on screen are asked for again in the new form, and
        // replaced as they arrive.
        experiments.merged_buildings = !experiments.merged_buildings;
        info!(
            "building parts as one mesh per chunk: {}",
            on_off(experiments.merged_buildings)
        );
    }
    if keys.just_pressed(KeyCode::F11) {
        experiments.cull_back_faces = !experiments.cull_back_faces;
        info!(
            "back faces of models: {}",
            if experiments.cull_back_faces {
                "not drawn"
            } else {
                "drawn"
            }
        );
        let material = loader.and_then(|loader| materials.get_mut(&loader.part_material));
        if let Some(mut material) = material {
            let cull = experiments.cull_back_faces;
            material.double_sided = !cull;
            material.cull_mode = cull.then_some(Face::Back);
        }
    }
}

/// The edge smoothing for a camera.
fn msaa(experiments: Experiments) -> Msaa {
    if experiments.msaa {
        Msaa::Sample4
    } else {
        Msaa::Off
    }
}

/// Asks for the terrain and the trees that have come into range and
/// removes what has gone out of it.
fn request_chunks(
    mut commands: Commands,
    view: Option<Res<RideView>>,
    loader: Option<ResMut<ChunkLoader>>,
    distance: Res<DrawDistance>,
    tree_model_range: Res<TreeModelRange>,
    experiments: Res<Experiments>,
    mut ready: ResMut<WorldReady>,
    mut work: ResMut<FrameWork>,
) {
    let (Some(view), Some(mut loader)) = (view, loader) else {
        return;
    };
    let loader = &mut *loader;
    let world = Arc::clone(&loader.world);
    let rider = world.pose_at(view.distance_m).position;
    let chunk_size = world.terrain_chunk_size_m();
    let near = |radius_m: f64| world.terrain_chunks_near(rider.east_m, rider.north_m, radius_m);

    // --- Terrain ---
    // Remove chunks well outside the range. The extra margin stops chunks
    // at the edge from being built and removed over and over.
    let load_m = distance.metres;
    let keep: HashSet<ChunkId> = near(load_m + chunk_size).into_iter().collect();
    loader.terrain.retain(|id, state| {
        if keep.contains(id) {
            return true;
        }
        if let TerrainState::Loaded(entity) = state {
            commands.entity(*entity).despawn();
            work.removed += 1;
        }
        // A pending chunk that is no longer wanted is dropped when it
        // arrives.
        false
    });
    // Ask for the nearest missing chunks first, a limited number at a time
    // so that the queue can follow the rider.
    let mut pending = loader.pending();
    let mut missing = 0;
    for id in near(load_m) {
        if loader.terrain.contains_key(&id) {
            continue;
        }
        missing += 1;
        if pending < MAX_PENDING_CHUNKS && loader.jobs.send(Job::Terrain(id)).is_ok() {
            loader.terrain.insert(id, TerrainState::Pending);
            pending += 1;
        }
    }

    // --- Buildings ---
    if world.has_buildings() {
        let range = BUILDING_RANGE_M.min(load_m);
        let keep: HashSet<ChunkId> = near(range + chunk_size).into_iter().collect();
        loader.buildings.retain(|id, state| {
            if keep.contains(id) {
                return true;
            }
            if let Some((_, Some(entity))) = state.shown {
                commands.entity(entity).despawn();
                work.removed += 1;
            }
            false
        });
        for id in near(range) {
            // The distance from the rider to the nearest part of the chunk.
            let (west, south) = (f64::from(id.x) * chunk_size, f64::from(id.y) * chunk_size);
            let nearest_east = rider.east_m.clamp(west, west + chunk_size);
            let nearest_north = rider.north_m.clamp(south, south + chunk_size);
            let chunk_distance = (nearest_east - rider.east_m).hypot(nearest_north - rider.north_m);
            let wanted = if chunk_distance <= BUILDING_DETAIL_RANGE_M {
                BuildingDetail::Parts
            } else {
                BuildingDetail::Blocks
            };
            let state = loader.buildings.entry(id).or_insert(BuildingState {
                shown: None,
                pending: None,
            });
            let wanted = (wanted, experiments.merged_buildings);
            let shown = state.shown.map(|(form, _)| form);
            if shown == Some(wanted) || state.pending == Some(wanted) {
                continue;
            }
            missing += 1;
            if state.pending.is_none()
                && pending < MAX_PENDING_CHUNKS
                && loader
                    .jobs
                    .send(Job::Buildings(id, wanted.0, wanted.1))
                    .is_ok()
            {
                state.pending = Some(wanted);
                pending += 1;
            }
        }
    }

    // --- Props and railway track ---
    if loader.prop_meshes.is_some() || world.has_rails() || world.has_roads() {
        let range = PROP_RANGE_M.min(load_m);
        let keep: HashSet<ChunkId> = near(range + chunk_size).into_iter().collect();
        loader.props.retain(|id, state| {
            if keep.contains(id) {
                return true;
            }
            if let Some(Some(entity)) = state {
                commands.entity(*entity).despawn();
                work.removed += 1;
            }
            false
        });
        for id in near(range) {
            if loader.props.contains_key(&id) {
                continue;
            }
            missing += 1;
            if pending < MAX_PENDING_CHUNKS && loader.jobs.send(Job::Props(id)).is_ok() {
                loader.props.insert(id, None);
                pending += 1;
            }
        }
    }

    // --- Trees ---
    let model_levels = if loader.tree_meshes.is_some() {
        tree_model_range.levels
    } else {
        0
    };
    let as_models = |level: usize| level < model_levels;
    if world.has_landcover() {
        // No trees beyond the draw distance: they would be lost in the fog.
        let tree_range = TREE_LEVEL_DISTANCES_M[TREE_LEVEL_DISTANCES_M.len() - 1].min(load_m);
        let keep: HashSet<ChunkId> = near(tree_range + chunk_size).into_iter().collect();
        loader.trees.retain(|id, state| {
            if keep.contains(id) {
                return true;
            }
            if let Some((_, Some(entity))) = state.shown {
                commands.entity(entity).despawn();
                work.removed += 1;
            }
            false
        });
        for id in near(tree_range) {
            // The distance from the rider to the nearest part of the chunk.
            let (west, south) = (f64::from(id.x) * chunk_size, f64::from(id.y) * chunk_size);
            let nearest_east = rider.east_m.clamp(west, west + chunk_size);
            let nearest_north = rider.north_m.clamp(south, south + chunk_size);
            let chunk_distance = (nearest_east - rider.east_m).hypot(nearest_north - rider.north_m);
            if chunk_distance > tree_range {
                continue;
            }
            let Some(wanted) = tree_level(chunk_distance) else {
                continue;
            };
            let state = loader.trees.entry(id).or_insert(TreeState {
                shown: None,
                pending: None,
            });
            let shown = state.shown.map(|(level, _)| level);
            if shown == Some(wanted) || state.pending == Some(wanted) {
                continue;
            }
            missing += 1;
            // Only one request per chunk at a time; a newer level is asked
            // for once the pending one has arrived.
            if state.pending.is_none()
                && pending < MAX_PENDING_CHUNKS
                && loader
                    .jobs
                    .send(Job::Trees(id, wanted, as_models(wanted)))
                    .is_ok()
            {
                state.pending = Some(wanted);
                pending += 1;
            }
        }
    }

    ready.0 = missing == 0 && pending == 0;
}

/// Puts finished chunks on screen.
fn receive_chunks(
    mut commands: Commands,
    loader: Option<ResMut<ChunkLoader>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut work: ResMut<FrameWork>,
) {
    let Some(mut loader) = loader else {
        return;
    };
    let loader = &mut *loader;
    let built: Vec<Built> = {
        let results = loader
            .results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        results.try_iter().collect()
    };
    let mut shown = 0;
    let mut trees_shown = 0;
    let mut buildings_shown = 0;
    for Built { job, product } in built {
        match job {
            Job::Terrain(id) => {
                // Only chunks that are still wanted.
                if !matches!(loader.terrain.get(&id), Some(TerrainState::Pending)) {
                    continue;
                }
                let Product::Mesh(Some((origin, mesh))) = product else {
                    continue;
                };
                let entity = commands
                    .spawn((
                        TerrainChunk,
                        Mesh3d(meshes.add(to_bevy_mesh(mesh))),
                        MeshMaterial3d(loader.material.clone()),
                        WorldAnchor(origin),
                        Transform::default(),
                    ))
                    .id();
                loader.terrain.insert(id, TerrainState::Loaded(entity));
                shown += 1;
            }
            Job::Props(id) => {
                // Only chunks that are still wanted.
                if !matches!(loader.props.get(&id), Some(None)) {
                    continue;
                }
                let Product::Props(props) = product else {
                    continue;
                };
                let entity = props.map(|(origin, props, on_the_ground)| {
                    let parent = commands
                        .spawn((
                            PropChunk,
                            WorldAnchor(origin),
                            Transform::default(),
                            Visibility::default(),
                        ))
                        .id();
                    for mesh in on_the_ground {
                        commands.spawn((
                            Mesh3d(meshes.add(to_bevy_mesh(mesh))),
                            MeshMaterial3d(loader.material.clone()),
                            Transform::default(),
                            ChildOf(parent),
                        ));
                    }
                    if let Some(models) = &loader.prop_meshes {
                        let bundles: Vec<_> = props
                            .iter()
                            .filter_map(|prop| {
                                let (mesh, transform) = models.place(prop)?;
                                Some((
                                    Prop,
                                    Mesh3d(mesh),
                                    MeshMaterial3d(models.material.clone()),
                                    transform,
                                    ChildOf(parent),
                                ))
                            })
                            .collect();
                        commands.spawn_batch(bundles);
                    }
                    parent
                });
                loader.props.insert(id, Some(entity));
                // A chunk without props is not worth a note.
                shown += usize::from(entity.is_some());
            }
            Job::Buildings(id, detail, merged) => {
                let Some(state) = loader.buildings.get_mut(&id) else {
                    continue; // The chunk went out of range meanwhile.
                };
                if state.pending != Some((detail, merged)) {
                    continue;
                }
                state.pending = None;
                let Product::Buildings(plan, merged_parts) = product else {
                    continue;
                };
                // Replace what is shown so far.
                if let Some((_, Some(old))) = state.shown {
                    commands.entity(old).despawn();
                }
                let entity = plan.map(|plan| {
                    let parent = commands
                        .spawn((
                            BuildingChunk,
                            WorldAnchor(plan.origin),
                            Transform::default(),
                            Visibility::default(),
                        ))
                        .id();
                    if let Some(mesh) = plan.extruded {
                        commands.spawn((
                            Mesh3d(meshes.add(to_bevy_mesh(mesh))),
                            MeshMaterial3d(loader.material.clone()),
                            Transform::default(),
                            ChildOf(parent),
                        ));
                    }
                    if let Some((mesh, parts)) = merged_parts {
                        commands.spawn((
                            MergedParts(parts),
                            Mesh3d(meshes.add(to_bevy_mesh(mesh))),
                            MeshMaterial3d(loader.part_material.clone()),
                            Transform::default(),
                            ChildOf(parent),
                        ));
                        buildings_shown += parts;
                    }
                    if let Some(models) = &loader.building_meshes {
                        let bundles: Vec<_> = plan
                            .placements
                            .iter()
                            .filter_map(|placement| {
                                let (mesh, transform) = models.place(placement)?;
                                Some((
                                    PartBuilding,
                                    Mesh3d(mesh),
                                    MeshMaterial3d(models.material.clone()),
                                    transform,
                                    ChildOf(parent),
                                ))
                            })
                            .collect();
                        buildings_shown += bundles.len();
                        commands.spawn_batch(bundles);
                    }
                    parent
                });
                if let Some(state) = loader.buildings.get_mut(&id) {
                    state.shown = Some(((detail, merged), entity));
                }
                shown += 1;
            }
            Job::Trees(id, level, _) => {
                let Some(state) = loader.trees.get_mut(&id) else {
                    continue; // The chunk went out of range meanwhile.
                };
                if state.pending != Some(level) {
                    continue;
                }
                state.pending = None;
                // Replace the trees shown so far with the new level.
                if let Some((_, Some(old))) = state.shown {
                    commands.entity(old).despawn();
                }
                let entity = match product {
                    Product::Mesh(mesh) => mesh.map(|(origin, mesh)| {
                        commands
                            .spawn((
                                TreeChunk,
                                Mesh3d(meshes.add(to_bevy_mesh(mesh))),
                                MeshMaterial3d(loader.material.clone()),
                                WorldAnchor(origin),
                                Transform::default(),
                            ))
                            .id()
                    }),
                    Product::Trees(trees) => trees.map(|(origin, trees)| {
                        // The chunk is the parent, placed every frame like
                        // any other piece of the world; the trees keep
                        // their places relative to it.
                        let parent = commands
                            .spawn((
                                TreeChunk,
                                WorldAnchor(origin),
                                Transform::default(),
                                Visibility::default(),
                            ))
                            .id();
                        if let Some(models) = &loader.tree_meshes {
                            let material = models.material.clone();
                            let bundles: Vec<_> = trees
                                .iter()
                                .filter_map(|tree| {
                                    let (mesh, scale) = models.pick(tree)?;
                                    Some((
                                        ModelTree,
                                        Mesh3d(mesh),
                                        MeshMaterial3d(material.clone()),
                                        Transform {
                                            translation: Vec3::from_array(tree.offset),
                                            rotation: Quat::from_rotation_y(tree.turn),
                                            scale: Vec3::splat(scale),
                                        },
                                        ChildOf(parent),
                                    ))
                                })
                                .collect();
                            trees_shown += bundles.len();
                            commands.spawn_batch(bundles);
                        }
                        parent
                    }),
                    Product::Buildings(..) | Product::Props(_) => None,
                };
                state.shown = Some((level, entity));
                shown += 1;
            }
        }
    }
    work.shown += shown;
    // Building parts count with the model trees: both are entities put on
    // screen in bulk.
    work.trees_shown += trees_shown + buildings_shown;
}

/// Points the camera along the road and places every piece of the world
/// relative to it.
fn place_everything(
    view: Option<Res<RideView>>,
    look: Res<LookOffset>,
    mut cameras: Query<&mut Transform, With<Camera3d>>,
    mut anchored: Query<(&WorldAnchor, &mut Transform), (Without<Camera3d>, Without<Sea>)>,
    mut seas: Query<&mut Transform, (With<Sea>, Without<Camera3d>)>,
) {
    let Some(view) = view else {
        return;
    };
    let world = &view.world;
    let pose = world.pose_at(view.distance_m);
    let eye = WorldPoint {
        up_m: pose.position.up_m + EYE_HEIGHT_M,
        ..pose.position
    };

    // Look at a point on the road ahead. At the very end of the route
    // there is no road ahead, so keep looking the way the road goes.
    let ahead = world.pose_at(view.distance_m + LOOK_AHEAD_M);
    let mut target = WorldPoint {
        up_m: ahead.position.up_m + EYE_HEIGHT_M,
        ..ahead.position
    };
    let reach = (target.east_m - eye.east_m).hypot(target.north_m - eye.north_m);
    if reach < 1.0 {
        target = WorldPoint {
            east_m: eye.east_m + pose.heading[0] * LOOK_AHEAD_M,
            north_m: eye.north_m + pose.heading[1] * LOOK_AHEAD_M,
            up_m: eye.up_m,
        };
    }
    let direction = Vec3::from_array(target.relative_to(eye));
    for mut camera in &mut cameras {
        *camera = Transform::from_rotation(look_rotation(direction, *look));
    }

    for (anchor, mut transform) in &mut anchored {
        transform.translation = Vec3::from_array(anchor.0.relative_to(eye));
    }
    for mut sea in &mut seas {
        let level = WorldPoint {
            up_m: world.sea_level_m(),
            ..eye
        };
        sea.translation = Vec3::from_array(level.relative_to(eye));
    }
}

/// F9 and F10 switch the buildings and the trees off and on.
fn switch_layers(
    keys: Res<ButtonInput<KeyCode>>,
    mut layers: ResMut<Layers>,
    mut buildings: Query<&mut Visibility, (With<BuildingChunk>, Without<TreeChunk>)>,
    mut trees: Query<&mut Visibility, (With<TreeChunk>, Without<BuildingChunk>)>,
) {
    if keys.just_pressed(KeyCode::F9) {
        layers.buildings = !layers.buildings;
        info!("buildings: {}", if layers.buildings { "on" } else { "off" });
    }
    if keys.just_pressed(KeyCode::F10) {
        layers.trees = !layers.trees;
        info!("trees: {}", if layers.trees { "on" } else { "off" });
    }
    // Every frame, so that chunks that have just arrived follow too. A
    // chunk's visibility is inherited by the trees and buildings in it.
    let wanted = |on: bool| {
        if on {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        }
    };
    for mut visibility in &mut buildings {
        visibility.set_if_neq(wanted(layers.buildings));
    }
    for mut visibility in &mut trees {
        visibility.set_if_neq(wanted(layers.trees));
    }
}

/// Notes the frame rate in the log every few seconds, with how much is on
/// screen, so that a log from a test machine shows what a scene costs.
fn note_frame_rate(
    time: Res<Time<Real>>,
    loader: Option<Res<ChunkLoader>>,
    layers: Res<Layers>,
    distance: Res<DrawDistance>,
    tree_model_range: Res<TreeModelRange>,
    mut stats: ResMut<FrameStats>,
    model_trees: Query<(), With<ModelTree>>,
    part_buildings: Query<(), With<PartBuilding>>,
    merged_parts: Query<&MergedParts>,
    experiments: Res<Experiments>,
    diagnostics: Option<Res<DiagnosticsStore>>,
    tree_chunks: Query<(), With<TreeChunk>>,
    building_chunks: Query<(), With<BuildingChunk>>,
    terrain_chunks: Query<(), With<TerrainChunk>>,
    props: Query<(), With<Prop>>,
) {
    if loader.is_none() {
        return;
    }
    let frame_s = time.delta_secs_f64();
    stats.frames += 1;
    stats.seconds += frame_s;
    stats.slowest_s = stats.slowest_s.max(frame_s);
    if stats.seconds < FRAME_RATE_NOTE_S {
        return;
    }
    info!(
        "frame rate: {:.0} fps over {:.0} s (slowest frame {:.0} ms); draw distance {:.0} m, tree models \
         up to {:.0} m; on screen: {} terrain chunks, {} tree chunks with {} model trees{}, {} building \
         chunks with {} parts{}, {} props; smooth edges {}, building parts {}, back faces of models {}",
        f64::from(stats.frames) / stats.seconds,
        stats.seconds,
        stats.slowest_s * 1000.0,
        distance.metres,
        tree_model_range.metres(),
        terrain_chunks.iter().count(),
        tree_chunks.iter().count(),
        model_trees.iter().count(),
        if layers.trees { "" } else { " (hidden)" },
        building_chunks.iter().count(),
        part_buildings.iter().count() + merged_parts.iter().map(|parts| parts.0).sum::<usize>(),
        if layers.buildings { "" } else { " (hidden)" },
        props.iter().count(),
        if experiments.msaa { "on" } else { "off" },
        if experiments.merged_buildings {
            "merged"
        } else {
            "separate"
        },
        if experiments.cull_back_faces {
            "not drawn"
        } else {
            "drawn"
        },
    );
    if let Some(note) = diagnostics.and_then(|store| render_note(&store)) {
        info!("render passes: {note}");
    }
    *stats = FrameStats::default();
}

/// What the renderer measured lately, pass by pass: the time the GPU and
/// the CPU spent, and how much was drawn. `None` without measurements
/// (they are taken with `--render-stats`, where the graphics API has
/// them).
fn render_note(store: &DiagnosticsStore) -> Option<String> {
    // By pass, then by what was measured; in order, so that the line reads
    // the same every time.
    let mut passes: std::collections::BTreeMap<String, std::collections::BTreeMap<String, f64>> =
        Default::default();
    for diagnostic in store.iter() {
        let path = diagnostic.path().as_str();
        let Some((pass, field)) = path
            .strip_prefix("render/")
            .and_then(|rest| rest.rsplit_once('/'))
        else {
            continue;
        };
        if let Some(value) = diagnostic.average() {
            passes
                .entry(pass.to_owned())
                .or_default()
                .insert(field.to_owned(), value);
        }
    }
    let notes: Vec<String> = passes
        .iter()
        .filter_map(|(pass, fields)| {
            let time = |field: &str| fields.get(field).copied();
            // Passes that take no time to speak of are left out.
            let (gpu, cpu) = (time("elapsed_gpu"), time("elapsed_cpu"));
            if gpu.unwrap_or(0.0) < 0.1 && cpu.unwrap_or(0.0) < 0.1 {
                return None;
            }
            let mut note = pass.clone();
            if let Some(gpu) = gpu {
                note += &format!(" GPU {gpu:.1} ms");
            }
            if let Some(cpu) = cpu {
                note += &format!(" CPU {cpu:.1} ms");
            }
            for (field, name) in [
                ("vertex_shader_invocations", "vertices"),
                ("clipper_primitives_out", "triangles"),
                ("fragment_shader_invocations", "fragments"),
            ] {
                if let Some(count) = time(field) {
                    note += &format!(" {name} {:.0} k", count / 1000.0);
                }
            }
            Some(note)
        })
        .collect();
    (!notes.is_empty()).then(|| notes.join("; "))
}

/// Notes in the log when a frame took much longer than the ones before
/// it, with what the world view was doing at the time. This is how to tell,
/// on a machine without development tools, whether stutter comes from
/// loading chunks or from something else (spec 13.6).
fn note_slow_frames(
    time: Res<Time<Real>>,
    loader: Option<Res<ChunkLoader>>,
    mut work: ResMut<FrameWork>,
) {
    let frame_s = time.delta_secs_f64();
    let now_s = time.elapsed_secs_f64();
    let done = (now_s, work.shown, work.removed, work.trees_shown);
    work.shown = 0;
    work.removed = 0;
    work.trees_shown = 0;
    if done.1 + done.2 + done.3 > 0 {
        work.recent.push_back(done);
    }
    while work
        .recent
        .front()
        .is_some_and(|(at_s, ..)| now_s - at_s > RECENT_WORK_S)
    {
        work.recent.pop_front();
    }
    let (shown, removed, trees) = work
        .recent
        .iter()
        .fold((0, 0, 0), |sum, (_, shown, removed, trees)| {
            (sum.0 + shown, sum.1 + removed, sum.2 + trees)
        });
    if frame_s <= 0.0 {
        return;
    }
    let slow = work.average_s > 0.0
        && frame_s > work.average_s * SLOW_FRAME_FACTOR
        && frame_s > SLOW_FRAME_MIN_S;
    // At most one note a second, and none during the first seconds, when
    // everything is loading at once.
    if slow && now_s > 10.0 && now_s - work.last_noted_s >= 1.0 {
        work.last_noted_s = now_s;
        let building = loader.as_ref().map_or(0, |loader| loader.pending());
        info!(
            "slow frame: {:.0} ms (recent frames: {:.0} ms); in the last {RECENT_WORK_S} s: chunks shown \
             {shown}, removed {removed}, models shown {trees}; being built {building}",
            frame_s * 1000.0,
            work.average_s * 1000.0
        );
    }
    // Follow the frame time slowly, so that one slow frame hardly moves
    // the average.
    work.average_s = if work.average_s > 0.0 {
        work.average_s * 0.95 + frame_s * 0.05
    } else {
        frame_s
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::AssetPlugin;
    use ekagen_geo::LatLon;
    use ekagen_osm_extract::{Area, AreaKind, Coord, MapData};
    use ekagen_route::{NormalizeSettings, RawPoint, RawRoute, Route, RouteFormat};
    use ekagen_terrain::ElevationSource;
    use ekagen_worldgen::WorldSettings;
    use std::time::{Duration, Instant};

    /// A straight 3 km route heading north, climbing 2%, over terrain that
    /// is a constant 80 m (the route file says 100 m at the start).
    fn test_route() -> Route {
        let points = (0..=300)
            .map(|index| {
                let distance = f64::from(index) * 10.0;
                RawPoint {
                    position: LatLon::new(38.0 + distance / 111_000.0, 140.0)
                        .expect("valid coordinate"),
                    elevation_m: Some(100.0 + 0.02 * distance),
                }
            })
            .collect();
        let raw = RawRoute {
            format: RouteFormat::Gpx,
            name: None,
            points,
            elevation_from_terrain: false,
        };
        Route::from_raw(&raw, &NormalizeSettings::default()).expect("a rideable route")
    }

    fn test_world() -> Arc<World> {
        let terrain: Arc<dyn ElevationSource> = Arc::new(|_: LatLon| Some(80.0));
        Arc::new(World::new(
            &test_route(),
            terrain,
            None,
            WorldSettings::default(),
        ))
    }

    /// The same route, in a forest that covers everything within a degree.
    fn forest_world() -> Arc<World> {
        let corner = |lat: f64, lon: f64| Coord::from_degrees(lat, lon);
        let forest = Area {
            kind: AreaKind::Forest,
            id: 1,
            outer: vec![vec![
                corner(37.5, 139.5),
                corner(37.5, 140.5),
                corner(38.5, 140.5),
                corner(38.5, 139.5),
                corner(37.5, 139.5),
            ]],
            inner: Vec::new(),
            building: None,
        };
        let map = MapData {
            areas: vec![forest],
            ..MapData::default()
        };
        let route = test_route();
        let terrain: Arc<dyn ElevationSource> = Arc::new(|_: LatLon| Some(80.0));
        Arc::new(World::new(
            &route,
            terrain,
            Some(&map),
            WorldSettings::default(),
        ))
    }

    /// The world view without a window or a GPU: everything except the
    /// drawing itself.
    fn test_app(world: Arc<World>, distance_m: f64) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_plugins(WorldViewPlugin)
            .insert_resource(RideView { world, distance_m });
        app
    }

    /// Runs frames until every terrain chunk in range is on screen.
    fn run_until_ready(app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            app.update();
            if app.world().resource::<WorldReady>().0 {
                // One more frame, so that the last chunks are placed.
                app.update();
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the terrain never finished loading"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn count<C: Component>(app: &mut App) -> usize {
        let mut query = app.world_mut().query::<&C>();
        query.iter(app.world()).count()
    }

    #[test]
    fn the_road_and_the_terrain_in_range_are_loaded() {
        let world = test_world();
        let mut app = test_app(Arc::clone(&world), 1500.0);
        app.insert_resource(DrawDistance { metres: 1000.0 });

        run_until_ready(&mut app);

        let rider = world.pose_at(1500.0).position;
        let expected = world
            .terrain_chunks_near(rider.east_m, rider.north_m, 1000.0)
            .len();
        assert!(expected > 20, "only {expected} chunks in range");
        assert_eq!(count::<TerrainChunk>(&mut app), expected);
        assert_eq!(count::<Sea>(&mut app), 1);
        // Without map data there is nothing else in the world: no road is
        // drawn from the route.
        assert_eq!(count::<WorldAnchor>(&mut app), expected);
    }

    #[test]
    fn everything_is_placed_relative_to_the_riders_eyes() {
        let world = test_world();
        let mut app = test_app(Arc::clone(&world), 1500.0);
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);

        let rider = world.pose_at(1500.0).position;
        let eye = WorldPoint {
            up_m: rider.up_m + EYE_HEIGHT_M,
            ..rider
        };
        let mut anchored = app.world_mut().query::<(&WorldAnchor, &Transform)>();
        for (anchor, transform) in anchored.iter(app.world()) {
            let expected = Vec3::from_array(anchor.0.relative_to(eye));
            assert!(transform.translation.distance(expected) < 1e-3);
        }

        // The camera sits at the origin and looks north (towards -z) and
        // slightly up the 2% climb.
        let mut cameras = app
            .world_mut()
            .query_filtered::<&Transform, With<Camera3d>>();
        let camera = cameras.single(app.world()).expect("one camera");
        assert_eq!(camera.translation, Vec3::ZERO);
        let forward = camera.forward();
        assert!(forward.z < -0.99, "looking {forward:?}");
        assert!((forward.y - 0.02).abs() < 0.005, "looking {forward:?}");

        // The sea is at sea level. The terrain was shifted up to meet the
        // road by their median difference: the road climbs from 100 m to
        // 160 m over terrain at 80 m, so by 50 m. Sea level moves with it.
        let mut seas = app.world_mut().query_filtered::<&Transform, With<Sea>>();
        let sea = seas.single(app.world()).expect("one sea");
        let expected_depth = (world.sea_level_m() - eye.up_m) as f32;
        assert!((sea.translation.y - expected_depth).abs() < 1e-3);
        assert!(
            (world.sea_level_m() - 50.0).abs() < 0.1,
            "{}",
            world.sea_level_m()
        );
    }

    #[test]
    fn terrain_behind_the_rider_is_removed() {
        let world = test_world();
        let mut app = test_app(Arc::clone(&world), 0.0);
        app.insert_resource(DrawDistance { metres: 600.0 });
        run_until_ready(&mut app);
        let at_start = count::<TerrainChunk>(&mut app);

        // Jump to the far end of the route, 3 km away.
        app.world_mut().resource_mut::<RideView>().distance_m = 3000.0;
        run_until_ready(&mut app);

        let rider = world.pose_at(3000.0).position;
        let in_range = world
            .terrain_chunks_near(rider.east_m, rider.north_m, 600.0)
            .len();
        let kept = world
            .terrain_chunks_near(rider.east_m, rider.north_m, 600.0 + 320.0)
            .len();
        let now = count::<TerrainChunk>(&mut app);
        assert!(at_start > 0);
        assert!(
            (in_range..=kept).contains(&now),
            "{now} chunks loaded, expected between {in_range} and {kept}"
        );
    }

    #[test]
    fn trees_are_drawn_near_the_rider_and_thinned_with_distance() {
        let world = forest_world();
        let mut app = test_app(Arc::clone(&world), 1500.0);
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);

        // One tree mesh per chunk within tree range.
        let rider = world.pose_at(1500.0).position;
        let in_range = world
            .terrain_chunks_near(rider.east_m, rider.north_m, 1100.0)
            .len();
        let tree_chunks = count::<TreeChunk>(&mut app);
        assert!(tree_chunks > 10, "{tree_chunks} tree chunks");
        assert!(tree_chunks <= in_range);

        // The level of detail falls with distance.
        let loader = app.world().resource::<ChunkLoader>();
        let level_at = |east: f64, north: f64| {
            let id = world.terrain_chunk_at(rider.east_m + east, rider.north_m + north);
            loader
                .trees
                .get(&id)
                .and_then(|state| state.shown)
                .map(|(level, _)| level)
        };
        assert_eq!(level_at(0.0, 0.0), Some(0));
        assert_eq!(level_at(500.0, 0.0), Some(1));
        assert_eq!(level_at(900.0, 0.0), Some(2));
        assert_eq!(level_at(3000.0, 0.0), None);
        // The attribution is on screen.
        let mut texts = app.world_mut().query::<&Text>();
        assert!(
            texts
                .iter(app.world())
                .any(|text| text.0.contains("OpenStreetMap"))
        );
    }

    #[test]
    fn trees_come_closer_in_detail_as_the_rider_approaches() {
        let world = forest_world();
        let mut app = test_app(Arc::clone(&world), 0.0);
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);

        // A chunk about 900 m up the road: far level at first.
        let ahead = world.pose_at(900.0).position;
        let id = world.terrain_chunk_at(ahead.east_m, ahead.north_m);
        let level = |app: &App| {
            app.world()
                .resource::<ChunkLoader>()
                .trees
                .get(&id)
                .and_then(|state| state.shown)
                .map(|(level, _)| level)
        };
        assert_eq!(level(&app), Some(2));

        app.world_mut().resource_mut::<RideView>().distance_m = 900.0;
        run_until_ready(&mut app);
        assert_eq!(level(&app), Some(0));
    }

    #[test]
    fn near_trees_are_models_when_there_are_models() {
        let world = forest_world();
        let mut app = test_app(Arc::clone(&world), 1500.0);
        app.insert_resource(TreeModelSet(Some(
            crate::part_models::test_support::bundled_models(),
        )));
        app.insert_resource(TreeModelRange { levels: 1 });
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);

        // Every tree of the nearest chunks is an entity of its own.
        let rider = world.pose_at(1500.0).position;
        let here = world.terrain_chunk_at(rider.east_m, rider.north_m);
        let expected = world.vegetation_chunk_trees(here, 0).unwrap().1.len();
        let models = count::<ModelTree>(&mut app);
        assert!(
            models >= expected,
            "{models} model trees, {expected} in one chunk"
        );

        // Each stands in a tree chunk, upright, between 7 m and 18 m tall.
        let heights: Vec<f32> = crate::part_models::test_support::bundled_models()
            .conifers
            .iter()
            .chain(&crate::part_models::test_support::bundled_models().broadleaves)
            .map(|model| model.height_m)
            .collect();
        let (shortest, tallest) = heights.iter().fold((f32::MAX, 0.0f32), |(low, high), &h| {
            (low.min(h), high.max(h))
        });
        let mut trees = app
            .world_mut()
            .query_filtered::<(&ChildOf, &Transform), With<ModelTree>>();
        let seen: Vec<(Entity, Transform)> = trees
            .iter(app.world())
            .map(|(parent, transform)| (parent.0, *transform))
            .collect();
        for (parent, transform) in &seen {
            assert!(app.world().get::<TreeChunk>(*parent).is_some());
            assert_eq!(transform.scale.x, transform.scale.y);
            assert!(transform.scale.x >= 7.0 / tallest - 1e-3);
            assert!(transform.scale.x <= 18.0 / shortest + 1e-3);
            assert!((transform.rotation * Vec3::Y - Vec3::Y).length() < 1e-5);
        }
        // Distant chunks are still single meshes.
        let loader = app.world().resource::<ChunkLoader>();
        let far = world.terrain_chunk_at(rider.east_m + 900.0, rider.north_m);
        let far_entity = loader.trees[&far].shown.unwrap().1.unwrap();
        assert!(app.world().get::<Mesh3d>(far_entity).is_some());
        let near_entity = loader.trees[&here].shown.unwrap().1.unwrap();
        assert!(app.world().get::<Mesh3d>(near_entity).is_none());

        // When the rider has gone, the models go with their chunk.
        app.world_mut().resource_mut::<RideView>().distance_m = 0.0;
        run_until_ready(&mut app);
        assert!(app.world().get_entity(near_entity).is_err());
        let mut trees = app
            .world_mut()
            .query_filtered::<&ChildOf, With<ModelTree>>();
        let parents: Vec<Entity> = trees.iter(app.world()).map(|parent| parent.0).collect();
        assert!(!parents.is_empty());
        for parent in parents {
            assert_ne!(parent, near_entity);
            assert!(app.world().get::<TreeChunk>(parent).is_some());
        }
    }

    #[test]
    fn the_range_of_tree_models_can_be_changed() {
        let world = forest_world();
        let mut app = test_app(Arc::clone(&world), 1500.0);
        app.insert_resource(TreeModelSet(Some(
            crate::part_models::test_support::bundled_models(),
        )));
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);
        assert_eq!(app.world().resource::<TreeModelRange>().metres(), 1100.0);

        let rider = world.pose_at(1500.0).position;
        let is_mesh = |app: &App, east: f64| {
            let id = world.terrain_chunk_at(rider.east_m + east, rider.north_m);
            let entity = app.world().resource::<ChunkLoader>().trees[&id]
                .shown
                .unwrap()
                .1
                .unwrap();
            app.world().get::<Mesh3d>(entity).is_some()
        };
        // By default the three nearest levels are models.
        assert!(!is_mesh(&app, 0.0));
        assert!(!is_mesh(&app, 500.0));
        assert!(!is_mesh(&app, 900.0));
        let all = count::<ModelTree>(&mut app);

        let press = |app: &mut App, key: KeyCode| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key);
            app.update();
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release(key);
            keys.clear();
        };
        // F5: only the nearest.
        press(&mut app, KeyCode::F5);
        run_until_ready(&mut app);
        assert!(!is_mesh(&app, 0.0));
        assert!(is_mesh(&app, 500.0));
        let nearest = count::<ModelTree>(&mut app);
        assert!(nearest < all);

        // F6: the two nearest.
        press(&mut app, KeyCode::F6);
        run_until_ready(&mut app);
        assert!(!is_mesh(&app, 500.0));
        assert!(is_mesh(&app, 900.0));
        let two = count::<ModelTree>(&mut app);
        assert!(nearest < two && two < all);

        // F7: back to all three.
        press(&mut app, KeyCode::F7);
        run_until_ready(&mut app);
        assert!(!is_mesh(&app, 900.0));
        assert_eq!(count::<ModelTree>(&mut app), all);
    }

    /// The test route through a town: rows of houses either side of the
    /// road and one L-shaped hall, generated with the bundled parts.
    fn town_world() -> Arc<World> {
        use ekagen_osm_extract::{Building, BuildingClass};
        let models = crate::part_models::test_support::bundled_buildings();
        // The route runs north along 140°E from 38°N. A degree of
        // latitude is about 111 km; of longitude here, about 87.8 km.
        let ring = |east_m: f64, north_m: f64, corners: &[[f64; 2]]| -> Vec<Coord> {
            let mut ring: Vec<Coord> = corners
                .iter()
                .map(|corner| {
                    Coord::from_degrees(
                        38.0 + (north_m + corner[1]) / 111_000.0,
                        140.0 + (east_m + corner[0]) / 87_800.0,
                    )
                })
                .collect();
            ring.push(ring[0]);
            ring
        };
        let building = |id: i64, class: BuildingClass, outer: Vec<Coord>| Area {
            kind: AreaKind::Building,
            id,
            outer: vec![outer],
            inner: Vec::new(),
            building: Some(Building {
                class,
                levels: None,
                height_m: None,
            }),
        };
        let house = [[0.0, 0.0], [8.0, 0.0], [8.0, 11.0], [0.0, 11.0]];
        let hall = [
            [0.0, 0.0],
            [40.0, 0.0],
            [40.0, 15.0],
            [15.0, 15.0],
            [15.0, 40.0],
            [0.0, 40.0],
        ];
        let mut areas = Vec::new();
        for row in 0..60 {
            let north = 300.0 + 20.0 * f64::from(row);
            for (side, east) in [(0, 25.0), (1, -33.0)] {
                let id = i64::from(row * 2 + side + 1);
                areas.push(building(
                    id,
                    BuildingClass::House,
                    ring(east, north, &house),
                ));
            }
        }
        areas.push(building(
            1000,
            BuildingClass::Industrial,
            ring(80.0, 1400.0, &hall),
        ));
        let map = MapData {
            areas,
            ..MapData::default()
        };
        let terrain: Arc<dyn ElevationSource> = Arc::new(|_: LatLon| Some(80.0));
        Arc::new(World::new(
            &test_route(),
            terrain,
            Some(&map),
            WorldSettings {
                buildings: ekagen_worldgen::BuildingSettings {
                    parts: models.parts(),
                    ..Default::default()
                },
                ..WorldSettings::default()
            },
        ))
    }

    #[test]
    fn buildings_are_drawn_as_parts_and_as_extruded_outlines() {
        let world = town_world();
        assert!(world.has_buildings());
        // From the far end of the town: the houses stretch from 100 m to
        // 1300 m behind the rider.
        let mut app = test_app(Arc::clone(&world), 1600.0);
        app.insert_resource(BuildingModelSet(Some(
            crate::part_models::test_support::bundled_buildings(),
        )));
        app.insert_resource(DrawDistance { metres: 2000.0 });
        run_until_ready(&mut app);

        // The houses near the rider are parts; those in chunks more than
        // 350 m away are plain blocks.
        let parts = count::<PartBuilding>(&mut app);
        assert!((20..100).contains(&parts), "{parts} parts");
        let chunks = count::<BuildingChunk>(&mut app);
        assert!((4..=16).contains(&chunks), "{chunks} building chunks");
        let rider = world.pose_at(1600.0).position;
        let detail_at = |app: &App, north_m: f64| {
            let id = world.terrain_chunk_at(rider.east_m + 28.0, rider.north_m + north_m);
            app.world().resource::<ChunkLoader>().buildings[&id]
                .shown
                .map(|(detail, _)| detail)
        };
        assert_eq!(
            detail_at(&app, -200.0),
            Some((BuildingDetail::Parts, false))
        );
        assert_eq!(
            detail_at(&app, -1250.0),
            Some((BuildingDetail::Blocks, false))
        );

        // Each part stands upright in a building chunk, at a sensible size.
        let mut query = app
            .world_mut()
            .query_filtered::<(&ChildOf, &Transform), With<PartBuilding>>();
        let seen: Vec<(Entity, Transform)> = query
            .iter(app.world())
            .map(|(parent, transform)| (parent.0, *transform))
            .collect();
        for (parent, transform) in &seen {
            assert!(app.world().get::<BuildingChunk>(*parent).is_some());
            assert!((transform.rotation * Vec3::Y - Vec3::Y).length() < 1e-5);
            for scale in transform.scale.to_array() {
                assert!((0.5..=2.0).contains(&scale), "{:?}", transform.scale);
            }
        }
        // The hall is extruded, and the distant chunk is one mesh of
        // blocks: two chunks have a mesh child that is not a part.
        let mut meshes = app
            .world_mut()
            .query_filtered::<&ChildOf, (With<Mesh3d>, Without<PartBuilding>, Without<ModelTree>)>(
            );
        let extruded = meshes
            .iter(app.world())
            .filter(|parent| app.world().get::<BuildingChunk>(parent.0).is_some())
            .count();
        assert!(extruded >= 2, "{extruded} meshes");

        // As the rider approaches the first rows, their blocks become
        // parts.
        app.world_mut().resource_mut::<RideView>().distance_m = 400.0;
        run_until_ready(&mut app);
        let first_row = world.terrain_chunk_at(rider.east_m + 28.0, rider.north_m - 1250.0);
        let loader = app.world().resource::<ChunkLoader>();
        assert_eq!(
            loader.buildings[&first_row].shown.map(|(detail, _)| detail),
            Some((BuildingDetail::Parts, false))
        );

        // Far from the town, the buildings are gone.
        app.world_mut().resource_mut::<RideView>().distance_m = 3000.0;
        app.insert_resource(DrawDistance { metres: 300.0 });
        run_until_ready(&mut app);
        assert_eq!(count::<PartBuilding>(&mut app), 0);
        assert_eq!(count::<BuildingChunk>(&mut app), 0);
    }

    #[test]
    fn without_models_every_building_is_extruded() {
        // The world was generated with parts, but the view has no models:
        // nothing is drawn for the placements, and nothing breaks.
        let world = town_world();
        let mut app = test_app(world, 1000.0);
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);
        assert_eq!(count::<PartBuilding>(&mut app), 0);
        assert!(count::<BuildingChunk>(&mut app) > 0);
    }

    #[test]
    fn parts_are_put_with_the_middle_of_their_base_on_the_spot() {
        let meshes = BuildingMeshes {
            models: vec![
                BuildingMesh {
                    mesh: Handle::default(),
                    front: Front::PlusZ,
                    center: [2.0, -1.0],
                },
                BuildingMesh {
                    mesh: Handle::default(),
                    front: Front::PlusX,
                    center: [0.0, 0.0],
                },
            ],
            material: Handle::default(),
        };
        let placement = BuildingPlacement {
            part: 0,
            offset: [10.0, 5.0, -20.0],
            // Facing west: a +z front turned to -x.
            yaw: -std::f32::consts::FRAC_PI_2,
            scale_width: 2.0,
            scale_depth: 3.0,
            scale_height: 1.5,
        };
        let (_, transform) = meshes.place(&placement).unwrap();
        // The middle of the model's base lands on the spot.
        let middle = transform.transform_point(Vec3::new(2.0, 0.0, -1.0));
        assert!(
            (middle - Vec3::new(10.0, 5.0, -20.0)).length() < 1e-4,
            "{middle}"
        );
        // Its front (+z) points west, and it is as wide (x) as asked.
        assert!((transform.rotation * Vec3::Z - Vec3::NEG_X).length() < 1e-5);
        assert_eq!(transform.scale, Vec3::new(2.0, 1.5, 3.0));

        // A model whose front is +x is turned so that +x points west, and
        // its width is along z.
        let (_, transform) = meshes
            .place(&BuildingPlacement {
                part: 1,
                ..placement
            })
            .unwrap();
        assert!((transform.rotation * Vec3::X - Vec3::NEG_X).length() < 1e-5);
        assert_eq!(transform.scale, Vec3::new(3.0, 1.5, 2.0));

        assert!(
            meshes
                .place(&BuildingPlacement {
                    part: 9,
                    ..placement
                })
                .is_none()
        );
    }

    #[test]
    fn merged_parts_are_the_same_shapes_in_the_same_places() {
        let models = crate::part_models::test_support::bundled_buildings();
        let placements = [
            BuildingPlacement {
                part: 0,
                offset: [10.0, 5.0, -20.0],
                yaw: 0.7,
                scale_width: 1.2,
                scale_depth: 0.8,
                scale_height: 1.5,
            },
            BuildingPlacement {
                part: 3,
                offset: [-40.0, 2.0, 15.0],
                yaw: -2.0,
                scale_width: 1.0,
                scale_depth: 1.0,
                scale_height: 1.0,
            },
            // A part that does not exist is left out.
            BuildingPlacement {
                part: usize::MAX,
                offset: [0.0; 3],
                yaw: 0.0,
                scale_width: 1.0,
                scale_depth: 1.0,
                scale_height: 1.0,
            },
        ];
        let (merged, parts) = merge_parts(&models, &placements).expect("two parts");
        assert_eq!(parts, 2);
        let (first, second) = (&models.models[0], &models.models[3]);
        let vertices = first.mesh.positions.len() + second.mesh.positions.len();
        assert_eq!(merged.positions.len(), vertices);
        assert_eq!(merged.normals.len(), vertices);
        assert_eq!(merged.colors.len(), vertices);
        assert_eq!(
            merged.indices.len(),
            first.mesh.indices.len() + second.mesh.indices.len()
        );
        assert!(
            merged
                .indices
                .iter()
                .all(|&index| (index as usize) < vertices)
        );

        // Each vertex is where its entity's transform would have put it.
        let mut at = 0;
        for (model, placement) in [(first, &placements[0]), (second, &placements[1])] {
            let transform = part_transform(model.front, model.center, placement);
            for (position, normal) in model.mesh.positions.iter().zip(&model.mesh.normals) {
                let expected = transform.transform_point(Vec3::from_array(*position));
                let got = Vec3::from_array(merged.positions[at]);
                assert!((got - expected).length() < 1e-3, "{got} {expected}");
                // Normals stay unit vectors, and upright faces stay upright.
                let merged_normal = Vec3::from_array(merged.normals[at]);
                assert!((merged_normal.length() - 1.0).abs() < 1e-4);
                if normal[1].abs() < 1e-6 {
                    assert!(merged_normal.y.abs() < 1e-4);
                }
                at += 1;
            }
        }
        // The triangles of the second part still face the same way: the
        // merged mesh has the same winding as the model.
        let offset = first.mesh.positions.len() as u32;
        assert_eq!(
            merged.indices[first.mesh.indices.len()],
            second.mesh.indices[0] + offset
        );

        assert!(merge_parts(&models, &[]).is_none());
    }

    #[test]
    fn building_parts_can_be_drawn_as_one_mesh_per_chunk() {
        let world = town_world();
        let mut app = test_app(Arc::clone(&world), 1600.0);
        app.insert_resource(BuildingModelSet(Some(
            crate::part_models::test_support::bundled_buildings(),
        )));
        app.insert_resource(DrawDistance { metres: 2000.0 });
        run_until_ready(&mut app);
        let separate = count::<PartBuilding>(&mut app);
        assert!(separate > 0);
        assert_eq!(count::<MergedParts>(&mut app), 0);
        let chunks = count::<BuildingChunk>(&mut app);

        // F8: the same parts, as one mesh in each chunk that has any.
        let press = |app: &mut App, key: KeyCode| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key);
            app.update();
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release(key);
            keys.clear();
        };
        press(&mut app, KeyCode::F8);
        assert!(app.world().resource::<Experiments>().merged_buildings);
        run_until_ready(&mut app);
        app.update();
        assert_eq!(count::<PartBuilding>(&mut app), 0);
        let mut query = app.world_mut().query::<(&MergedParts, &ChildOf)>();
        let merged: Vec<(usize, Entity)> = query
            .iter(app.world())
            .map(|(parts, parent)| (parts.0, parent.0))
            .collect();
        assert_eq!(
            merged.iter().map(|(parts, _)| parts).sum::<usize>(),
            separate
        );
        for (_, parent) in &merged {
            assert!(app.world().get::<BuildingChunk>(*parent).is_some());
        }
        assert_eq!(count::<BuildingChunk>(&mut app), chunks);

        // And back.
        press(&mut app, KeyCode::F8);
        run_until_ready(&mut app);
        app.update();
        assert_eq!(count::<PartBuilding>(&mut app), separate);
        assert_eq!(count::<MergedParts>(&mut app), 0);
    }

    #[test]
    fn the_other_experiments_switch_the_camera_and_the_material() {
        let mut app = test_app(town_world(), 1600.0);
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);
        let press = |app: &mut App, key: KeyCode| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key);
            app.update();
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release(key);
            keys.clear();
        };
        let camera_msaa = |app: &mut App| {
            let mut query = app.world_mut().query_filtered::<&Msaa, With<Camera3d>>();
            *query.single(app.world()).expect("one camera")
        };
        let culled = |app: &App| {
            let handle = app.world().resource::<ChunkLoader>().part_material.clone();
            let materials = app.world().resource::<Assets<StandardMaterial>>();
            materials.get(&handle).expect("the material").cull_mode
        };
        assert_eq!(camera_msaa(&mut app), Msaa::Sample4);
        assert_eq!(culled(&app), None);

        press(&mut app, KeyCode::F4);
        app.update();
        assert_eq!(camera_msaa(&mut app), Msaa::Off);
        press(&mut app, KeyCode::F11);
        assert_eq!(culled(&app), Some(Face::Back));

        press(&mut app, KeyCode::F4);
        app.update();
        assert_eq!(camera_msaa(&mut app), Msaa::Sample4);
        press(&mut app, KeyCode::F11);
        assert_eq!(culled(&app), None);
    }

    #[test]
    fn the_render_note_lists_the_passes_that_take_time() {
        use bevy::diagnostic::{Diagnostic, DiagnosticMeasurement, DiagnosticPath};
        let mut store = DiagnosticsStore::default();
        assert_eq!(render_note(&store), None);
        for (path, value) in [
            ("render/main_opaque_pass_3d/elapsed_gpu", 12.34),
            ("render/main_opaque_pass_3d/elapsed_cpu", 0.42),
            (
                "render/main_opaque_pass_3d/clipper_primitives_out",
                1_234_567.0,
            ),
            ("render/tonemapping/elapsed_gpu", 0.01),
            ("render/tonemapping/elapsed_cpu", 0.02),
            ("fps", 60.0),
        ] {
            let mut diagnostic = Diagnostic::new(DiagnosticPath::new(path));
            diagnostic.add_measurement(DiagnosticMeasurement {
                time: Instant::now(),
                value,
            });
            store.add(diagnostic);
        }
        assert_eq!(
            render_note(&store).as_deref(),
            Some("main_opaque_pass_3d GPU 12.3 ms CPU 0.4 ms triangles 1235 k")
        );
    }

    #[test]
    fn layers_can_be_switched_off_and_on() {
        let world = town_world();
        let mut app = test_app(world, 1000.0);
        app.insert_resource(BuildingModelSet(Some(
            crate::part_models::test_support::bundled_buildings(),
        )));
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);
        let hidden = |app: &mut App| {
            let mut query = app
                .world_mut()
                .query_filtered::<&Visibility, With<BuildingChunk>>();
            let all: Vec<bool> = query
                .iter(app.world())
                .map(|visibility| *visibility == Visibility::Hidden)
                .collect();
            assert!(!all.is_empty());
            (all.iter().filter(|hidden| **hidden).count(), all.len())
        };
        assert_eq!(hidden(&mut app).0, 0);

        let press = |app: &mut App, key: KeyCode| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key);
            app.update();
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release(key);
            keys.clear();
        };
        press(&mut app, KeyCode::F9);
        let (off, all) = hidden(&mut app);
        assert_eq!(off, all);
        assert!(!app.world().resource::<Layers>().buildings);
        assert!(app.world().resource::<Layers>().trees);

        press(&mut app, KeyCode::F9);
        assert_eq!(hidden(&mut app).0, 0);
    }

    #[test]
    fn boats_are_drawn_on_the_water() {
        // The test route beside a lake that covers everything east of it.
        let corner = |lat: f64, lon: f64| Coord::from_degrees(lat, lon);
        let lake = Area {
            kind: AreaKind::Water,
            id: 1,
            outer: vec![vec![
                corner(37.9, 140.001),
                corner(37.9, 140.2),
                corner(38.2, 140.2),
                corner(38.2, 140.001),
                corner(37.9, 140.001),
            ]],
            inner: Vec::new(),
            building: None,
        };
        let map = MapData {
            areas: vec![lake],
            ..MapData::default()
        };
        let terrain: Arc<dyn ElevationSource> = Arc::new(|_: LatLon| Some(80.0));
        let world = Arc::new(World::new(
            &test_route(),
            terrain,
            Some(&map),
            WorldSettings::default(),
        ));
        let mut app = test_app(Arc::clone(&world), 1500.0);
        app.insert_resource(PropModelSet(Some(
            crate::part_models::test_support::bundled_props(),
        )));
        app.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut app);

        let boats = count::<Prop>(&mut app);
        assert!(boats > 30, "{boats} boats");
        // Each is a child of a prop chunk, upright and at its real size,
        // east of the road.
        let mut query = app
            .world_mut()
            .query_filtered::<(&ChildOf, &Transform), With<Prop>>();
        let seen: Vec<(Entity, Transform)> = query
            .iter(app.world())
            .map(|(parent, transform)| (parent.0, *transform))
            .collect();
        for (parent, transform) in seen {
            assert!(app.world().get::<PropChunk>(parent).is_some());
            assert_eq!(transform.scale, Vec3::ONE);
            assert!((transform.rotation * Vec3::Y - Vec3::Y).length() < 1e-5);
        }

        // Without models there are no props, and nothing is asked for.
        let mut plain = test_app(world, 1500.0);
        plain.insert_resource(DrawDistance { metres: 1000.0 });
        run_until_ready(&mut plain);
        assert_eq!(count::<Prop>(&mut plain), 0);
        assert!(plain.world().resource::<ChunkLoader>().props.is_empty());
    }

    #[test]
    fn railways_and_trains_are_drawn() {
        use ekagen_osm_extract::{Line, LineKind};
        // Fifty lines running east from the test route, 400 m long.
        let lines = (0..50)
            .map(|index| Line {
                kind: LineKind::Railway,
                id: index + 1,
                points: vec![
                    Coord::from_degrees(38.009 + 0.0002 * index as f64, 140.001),
                    Coord::from_degrees(38.009 + 0.0002 * index as f64, 140.0055),
                ],
                bridge: false,
                tunnel: false,
                width_m: None,
            })
            .collect();
        let map = MapData {
            lines,
            ..MapData::default()
        };
        let terrain: Arc<dyn ElevationSource> = Arc::new(|_: LatLon| Some(80.0));
        let world = Arc::new(World::new(
            &test_route(),
            terrain,
            Some(&map),
            WorldSettings::default(),
        ));
        assert!(world.has_rails());
        let (_, cars) = world.rail_stats();
        assert!(cars > 10, "{cars} cars");

        // Without models the track is drawn all the same.
        let mut plain = test_app(Arc::clone(&world), 1500.0);
        plain.insert_resource(DrawDistance { metres: 2000.0 });
        run_until_ready(&mut plain);
        assert!(count::<PropChunk>(&mut plain) > 0);
        assert_eq!(count::<Prop>(&mut plain), 0);

        let mut app = test_app(world, 1500.0);
        app.insert_resource(PropModelSet(Some(
            crate::part_models::test_support::bundled_props(),
        )));
        app.insert_resource(DrawDistance { metres: 2000.0 });
        run_until_ready(&mut app);
        assert_eq!(count::<Prop>(&mut app), cars);
        // The track is a mesh child of a prop chunk that is not a prop.
        let mut meshes = app
            .world_mut()
            .query_filtered::<&ChildOf, (With<Mesh3d>, Without<Prop>)>();
        let tracks = meshes
            .iter(app.world())
            .filter(|parent| app.world().get::<PropChunk>(parent.0).is_some())
            .count();
        assert!(tracks > 0);
    }

    #[test]
    fn other_roads_are_drawn() {
        use ekagen_osm_extract::{Line, LineKind, RoadClass};
        // A road running east from the test route.
        let map = MapData {
            lines: vec![Line {
                kind: LineKind::Road(RoadClass::Minor),
                id: 1,
                points: vec![
                    Coord::from_degrees(38.0135, 140.0005),
                    Coord::from_degrees(38.0135, 140.006),
                ],
                bridge: false,
                tunnel: false,
                width_m: None,
            }],
            ..MapData::default()
        };
        let terrain: Arc<dyn ElevationSource> = Arc::new(|_: LatLon| Some(80.0));
        let world = Arc::new(World::new(
            &test_route(),
            terrain,
            Some(&map),
            WorldSettings::default(),
        ));
        assert!(world.has_roads());
        assert!(!world.has_rails());

        // No models are needed for roads.
        let mut app = test_app(world, 1500.0);
        app.insert_resource(DrawDistance { metres: 2000.0 });
        run_until_ready(&mut app);
        let chunks = count::<PropChunk>(&mut app);
        assert!((1..=3).contains(&chunks), "{chunks} chunks with a road");
        let mut meshes = app
            .world_mut()
            .query_filtered::<&ChildOf, (With<Mesh3d>, Without<Prop>)>();
        let roads = meshes
            .iter(app.world())
            .filter(|parent| app.world().get::<PropChunk>(parent.0).is_some())
            .count();
        assert_eq!(roads, chunks);
    }

    #[test]
    fn the_cars_of_a_set_of_railcars_go_together() {
        // Six leading cars and twelve following cars: set 4 is the fifth
        // leading car and the ninth and tenth following cars.
        assert_eq!(model_index(PropKind::RailcarHead, 8, 6), Some(4));
        assert_eq!(model_index(PropKind::Railcar, 8, 12), Some(8));
        assert_eq!(model_index(PropKind::Railcar, 9, 12), Some(9));
        // Set numbers beyond the sets there are wrap round together.
        for variant in (0..200u32).step_by(2) {
            let head = model_index(PropKind::RailcarHead, variant, 6).unwrap();
            for which in 0..2 {
                let follower = model_index(PropKind::Railcar, variant + which, 12).unwrap();
                assert_eq!(follower / 2, head);
                assert_eq!(follower % 2, which as usize);
            }
        }
        // Other kinds simply take one of their models.
        assert_eq!(model_index(PropKind::Wagon, 17, 14), Some(3));
        assert_eq!(model_index(PropKind::Boat, 5, 0), None);
    }

    #[test]
    fn the_view_turns_with_the_keys() {
        // Looking ahead is what it was without any turning.
        let ahead = Vec3::new(0.3, 0.05, -1.0);
        let plain = Transform::default().looking_to(ahead, Vec3::Y).rotation;
        let turned = look_rotation(ahead, LookOffset::default());
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            assert!((plain * axis - turned * axis).length() < 1e-5);
        }

        // A to the left, D to the right, W up, S down.
        let forward = |look: LookOffset| look_rotation(Vec3::NEG_Z, look) * Vec3::NEG_Z;
        let look = |left: f32, up: f32| look_after(LookOffset::default(), left, up, 0.1);
        assert!(forward(look(1.0, 0.0)).x < -0.1);
        assert!(forward(look(-1.0, 0.0)).x > 0.1);
        assert!(forward(look(0.0, 1.0)).y > 0.1);
        assert!(forward(look(0.0, -1.0)).y < -0.1);
        // The horizon stays level whichever way the view is turned.
        let right = look_rotation(ahead, look(1.0, 1.0)) * Vec3::X;
        assert!(right.y.abs() < 1e-5);

        // Turning goes all the way round; looking up stops short of
        // straight up.
        let mut all_round = LookOffset::default();
        let mut straight_up = LookOffset::default();
        for _ in 0..200 {
            all_round = look_after(all_round, 1.0, 0.0, 0.1);
            straight_up = look_after(straight_up, 0.0, 1.0, 0.1);
        }
        assert!((0.0..std::f32::consts::TAU).contains(&all_round.yaw));
        let up = forward(straight_up);
        assert!(up.y > 0.9 && up.y < 0.999, "{up}");
        // One very slow frame is not a leap.
        assert!(look_after(LookOffset::default(), 1.0, 0.0, 100.0).yaw <= LOOK_RATE * 0.25 + 1e-6);
    }

    #[test]
    fn the_keys_turn_the_camera_and_r_looks_ahead_again() {
        let mut app = test_app(test_world(), 500.0);
        run_until_ready(&mut app);
        let forward = |app: &mut App| {
            let mut cameras = app
                .world_mut()
                .query_filtered::<&Transform, With<Camera3d>>();
            *cameras.single(app.world()).unwrap().forward()
        };
        let ahead = forward(&mut app);

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::KeyA);
        // Real time has to pass for the view to turn.
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.world().resource::<LookOffset>().yaw < 0.05 {
            assert!(Instant::now() < deadline, "the view did not turn");
            std::thread::sleep(Duration::from_millis(5));
            app.update();
        }
        let turned = forward(&mut app);
        // The road runs north (-z); left of that is west (-x).
        assert!(turned.x < ahead.x - 0.02, "{ahead} then {turned}");

        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release(KeyCode::KeyA);
        keys.clear();
        keys.press(KeyCode::KeyR);
        app.update();
        assert_eq!(*app.world().resource::<LookOffset>(), LookOffset::default());
        assert!((forward(&mut app) - ahead).length() < 1e-4);
    }

    #[test]
    fn tree_levels_follow_the_distances() {
        assert_eq!(tree_level(0.0), Some(0));
        assert_eq!(tree_level(250.0), Some(0));
        assert_eq!(tree_level(251.0), Some(1));
        assert_eq!(tree_level(600.0), Some(1));
        assert_eq!(tree_level(1100.0), Some(2));
        assert_eq!(tree_level(1101.0), Some(3));
        assert_eq!(tree_level(2000.0), Some(3));
        assert_eq!(tree_level(2001.0), None);
    }

    #[test]
    fn nothing_happens_without_a_ride() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_plugins(WorldViewPlugin);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(count::<WorldAnchor>(&mut app), 0);
        assert_eq!(count::<Camera3d>(&mut app), 1);
    }
}
