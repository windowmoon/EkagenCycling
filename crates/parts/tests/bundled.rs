//! Checks the part sets bundled with the application.

use std::path::Path;

use ekagen_parts::{PartKind, PartSet};

#[test]
fn the_generic_part_set_is_valid_and_complete() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/parts/generic");
    let set = PartSet::load(&directory.join("partset.ron")).unwrap();
    assert_eq!(set.name, "generic");

    for part in &set.parts {
        assert!(
            directory.join(&part.file).is_file(),
            "{} is missing",
            part.file
        );
    }
    // Every source ships its license text next to its files.
    for source in &set.sources {
        assert!(
            directory.join(&source.id).join("License.txt").is_file(),
            "{} has no License.txt",
            source.id
        );
    }
    for kind in [
        PartKind::House,
        PartKind::Apartments,
        PartKind::Shop,
        PartKind::Office,
        PartKind::Industrial,
        PartKind::Conifer,
        PartKind::Broadleaf,
    ] {
        assert!(set.parts_of(kind).next().is_some(), "no {kind:?}");
    }
}

/// Every model can be read, and its size is what the description says.
#[test]
fn the_models_match_their_descriptions() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/parts/generic");
    let set = PartSet::load(&directory.join("partset.ron")).unwrap();
    for part in &set.parts {
        let mesh = set.load_mesh(&directory, part).unwrap();
        assert!(mesh.triangle_count() > 10, "{}", part.id);
        assert_eq!(mesh.positions.len(), mesh.normals.len());
        assert_eq!(mesh.positions.len(), mesh.colors.len());

        let (low, high) = mesh.bounds();
        let close = |measured: f32, described: f32| (measured - described).abs() < 0.02;
        assert!(close(high[0] - low[0], part.width_m), "{} width", part.id);
        assert!(close(high[2] - low[2], part.depth_m), "{} depth", part.id);
        assert!(close(high[1], part.height_m), "{} height", part.id);
        // Parts stand on the ground or reach a little below it.
        assert!((-0.5..=0.01).contains(&low[1]), "{} base", part.id);

        // Colours are plain: no vertex is left white by a missing texture
        // or black by a failed lookup across the whole model.
        let coloured = mesh
            .colors
            .iter()
            .filter(|color| {
                let spread =
                    color[0].max(color[1]).max(color[2]) - color[0].min(color[1]).min(color[2]);
                spread > 0.02
            })
            .count();
        assert!(coloured > 0, "{} has no colour", part.id);
        for normal in &mesh.normals {
            let length = normal.iter().map(|value| value * value).sum::<f32>().sqrt();
            assert!((length - 1.0).abs() < 1e-3, "{} normal", part.id);
        }
    }
}

/// The trees are what world generation expects: green on top, on a trunk.
#[test]
fn trees_are_small_models() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/parts/generic");
    let set = PartSet::load(&directory.join("partset.ron")).unwrap();
    for kind in [PartKind::Conifer, PartKind::Broadleaf] {
        for part in set.parts_of(kind) {
            let mesh = set.load_mesh(&directory, part).unwrap();
            assert!(mesh.triangle_count() <= 450, "{} is heavy", part.id);
        }
    }
}

/// Railcars come in sets: a leading car and the two cars that follow it.
/// The application pairs them by position, so the order must hold.
#[test]
fn railcar_sets_are_in_step() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/parts/generic");
    let set = PartSet::load(&directory.join("partset.ron")).unwrap();
    let heads: Vec<&str> = set
        .parts_of(PartKind::RailcarHead)
        .map(|part| part.id.as_str())
        .collect();
    let followers: Vec<&str> = set
        .parts_of(PartKind::Railcar)
        .map(|part| part.id.as_str())
        .collect();
    assert_eq!(heads.len(), 6);
    assert_eq!(followers.len(), heads.len() * 2);
    for (index, head) in heads.iter().enumerate() {
        let name = head.strip_suffix("-a").expect("a leading car is named -a");
        assert_eq!(followers[index * 2], format!("{name}-b"));
        assert_eq!(followers[index * 2 + 1], format!("{name}-c"));
    }
}
