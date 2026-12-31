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
//! The road is built once when the ride starts. Terrain is built in square
//! chunks on background threads as the rider approaches, and removed once
//! it is far behind, so that neither memory nor frame time grows with the
//! length of the route (spec 5.8).

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use ekagen_worldgen::{ChunkId, MeshData, World, WorldPoint};

use crate::ride_screen::{RideSystems, RideView};

/// The height of the rider's eyes above the road, in metres.
const EYE_HEIGHT_M: f64 = 1.5;
/// How far ahead along the road the camera looks, in metres. Looking at a
/// point ahead rather than straight along the current segment keeps the
/// view steady through bends.
const LOOK_AHEAD_M: f64 = 20.0;
/// The colour of the sky and of the haze that hides the edge of the world.
const SKY: Color = Color::srgb(0.58, 0.74, 0.90);
/// How many terrain chunks may be waiting to be built at once.
const MAX_PENDING_CHUNKS: usize = 24;

pub struct WorldViewPlugin;

impl Plugin for WorldViewPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(ClearColor(SKY))
            .init_resource::<DrawDistance>()
            .add_systems(Startup, spawn_camera_and_light)
            .add_systems(
                Update,
                (
                    start_world,
                    change_draw_distance,
                    request_terrain,
                    receive_terrain,
                    place_everything,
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

/// The state of the terrain around the rider.
#[derive(Resource)]
struct TerrainLoader {
    world: Arc<World>,
    /// Chunks that have been asked for or are on screen.
    chunks: HashMap<ChunkId, ChunkState>,
    requests: Sender<ChunkId>,
    results: Mutex<Receiver<BuiltChunk>>,
    material: Handle<StandardMaterial>,
}

enum ChunkState {
    Pending,
    Loaded(Entity),
}

struct BuiltChunk {
    id: ChunkId,
    origin: WorldPoint,
    mesh: MeshData,
}

impl TerrainLoader {
    /// How many terrain chunks have been requested but not yet built.
    fn pending(&self) -> usize {
        self.chunks
            .values()
            .filter(|state| matches!(state, ChunkState::Pending))
            .count()
    }
}

/// Whether the world on screen is complete: every chunk in range is built.
/// Used to delay screenshots until there is something to see.
#[derive(Resource, Default)]
pub struct WorldReady(pub bool);

fn spawn_camera_and_light(mut commands: Commands, distance: Res<DrawDistance>) {
    commands.spawn((
        Camera3d::default(),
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

/// When a ride begins: builds the road, creates the sea, and starts the
/// threads that build terrain.
fn start_world(
    mut commands: Commands,
    view: Option<Res<RideView>>,
    loader: Option<Res<TerrainLoader>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let (Some(view), None) = (view, loader) else {
        return;
    };
    let world = Arc::clone(&view.world);

    let road_material = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: 0.9,
        reflectance: 0.2,
        // The side faces are seen from outside only, but drawing both
        // sides costs little and avoids holes if a bend folds the road.
        double_sided: true,
        cull_mode: None,
        ..default()
    });
    for chunk in 0..world.road_chunk_count() {
        let (origin, mesh) = world.road_chunk_mesh(chunk);
        commands.spawn((
            Mesh3d(meshes.add(to_bevy_mesh(mesh))),
            MeshMaterial3d(road_material.clone()),
            WorldAnchor(origin),
            Transform::default(),
        ));
    }

    if world.has_terrain() {
        // Terrain below sea level is under water. One large flat square
        // that follows the rider stands in for the sea and for lakes at sea
        // level; real water bodies come with the map data.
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

    let terrain_material = materials.add(StandardMaterial {
        base_color: Color::WHITE,
        perceptual_roughness: 1.0,
        reflectance: 0.1,
        ..default()
    });
    let (requests, request_receiver) = mpsc::channel::<ChunkId>();
    let (result_sender, results) = mpsc::channel::<BuiltChunk>();
    let request_receiver = Arc::new(Mutex::new(request_receiver));
    let workers = std::thread::available_parallelism()
        .map(|count| count.get().saturating_sub(2).clamp(1, 4))
        .unwrap_or(1);
    for worker in 0..workers {
        let world = Arc::clone(&world);
        let requests = Arc::clone(&request_receiver);
        let results = result_sender.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("terrain-{worker}"))
            .spawn(move || {
                loop {
                    // Hold the lock only while taking a request, not while
                    // building.
                    let next = requests
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .recv();
                    let Ok(id) = next else {
                        return; // The application is closing.
                    };
                    let (origin, mesh) = world.terrain_chunk_mesh(id);
                    if results.send(BuiltChunk { id, origin, mesh }).is_err() {
                        return;
                    }
                }
            });
        if let Err(error) = spawned {
            error!("could not start a terrain thread: {error}");
        }
    }
    info!(
        "world started: {} road chunk(s), {workers} terrain thread(s), terrain data: {}",
        world.road_chunk_count(),
        if world.has_terrain() { "yes" } else { "no" }
    );
    commands.insert_resource(TerrainLoader {
        world,
        chunks: HashMap::new(),
        requests,
        results: Mutex::new(results),
        material: terrain_material,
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

/// Asks for the terrain chunks that have come into range and removes the
/// ones that have gone out of it.
fn request_terrain(
    mut commands: Commands,
    view: Option<Res<RideView>>,
    loader: Option<ResMut<TerrainLoader>>,
    distance: Res<DrawDistance>,
    mut ready: ResMut<WorldReady>,
) {
    let (Some(view), Some(mut loader)) = (view, loader) else {
        return;
    };
    let rider = loader.world.pose_at(view.distance_m).position;
    let wanted = loader
        .world
        .terrain_chunks_near(rider.east_m, rider.north_m, distance.metres);

    // Remove chunks well outside the range. The extra margin stops chunks
    // at the edge from being built and removed over and over.
    let keep_m = distance.metres + loader.world.terrain_chunk_size_m();
    let keep: std::collections::HashSet<ChunkId> = loader
        .world
        .terrain_chunks_near(rider.east_m, rider.north_m, keep_m)
        .into_iter()
        .collect();
    loader.chunks.retain(|id, state| {
        if keep.contains(id) {
            return true;
        }
        if let ChunkState::Loaded(entity) = state {
            commands.entity(*entity).despawn();
        }
        // A pending chunk that is no longer wanted is dropped when it
        // arrives.
        false
    });

    // Ask for the nearest missing chunks first, a limited number at a time
    // so that the queue can follow the rider.
    let mut pending = loader.pending();
    let mut missing = 0;
    for id in wanted {
        if loader.chunks.contains_key(&id) {
            continue;
        }
        missing += 1;
        if pending < MAX_PENDING_CHUNKS && loader.requests.send(id).is_ok() {
            loader.chunks.insert(id, ChunkState::Pending);
            pending += 1;
        }
    }
    ready.0 = missing == 0 && pending == 0;
}

/// Puts finished terrain chunks on screen.
fn receive_terrain(
    mut commands: Commands,
    loader: Option<ResMut<TerrainLoader>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let Some(mut loader) = loader else {
        return;
    };
    let built: Vec<BuiltChunk> = {
        let results = loader
            .results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        results.try_iter().collect()
    };
    for chunk in built {
        // Only chunks that are still wanted.
        if !matches!(loader.chunks.get(&chunk.id), Some(ChunkState::Pending)) {
            continue;
        }
        let entity = commands
            .spawn((
                TerrainChunk,
                Mesh3d(meshes.add(to_bevy_mesh(chunk.mesh))),
                MeshMaterial3d(loader.material.clone()),
                WorldAnchor(chunk.origin),
                Transform::default(),
            ))
            .id();
        loader.chunks.insert(chunk.id, ChunkState::Loaded(entity));
    }
}

/// Points the camera along the road and places every piece of the world
/// relative to it.
fn place_everything(
    view: Option<Res<RideView>>,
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
        *camera = Transform::default().looking_to(direction, Vec3::Y);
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

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::AssetPlugin;
    use ekagen_geo::LatLon;
    use ekagen_route::{NormalizeSettings, RawPoint, RawRoute, Route, RouteFormat};
    use ekagen_terrain::ElevationSource;
    use ekagen_worldgen::WorldSettings;
    use std::time::{Duration, Instant};

    /// A straight 3 km route heading north, climbing 2%, over terrain that
    /// is a constant 80 m (the route file says 100 m at the start).
    fn test_world() -> Arc<World> {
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
        let route = Route::from_raw(&raw, &NormalizeSettings::default()).expect("a rideable route");
        let terrain: Arc<dyn ElevationSource> = Arc::new(|_: LatLon| Some(80.0));
        Arc::new(World::new(&route, terrain, WorldSettings::default()))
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
        // Road chunks and terrain chunks are both anchored in the world.
        assert_eq!(
            count::<WorldAnchor>(&mut app),
            expected + world.road_chunk_count()
        );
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
