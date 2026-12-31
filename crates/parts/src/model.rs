//! Reads the model of a part into plain mesh data.
//!
//! The models this project uses are coloured in one of two simple ways:
//! each material has a plain colour, or the whole model shares one small
//! texture of colour swatches. Either way the colour of a vertex is known
//! when the file is read, so a model becomes a mesh with one colour per
//! vertex, like everything else the world is made of. No textures reach the
//! renderer, and every part can share one material.

use std::fmt;
use std::path::Path;

/// The triangles of a part, in metres.
///
/// The axes are those of glTF, which are also the render axes of the world:
/// x right (east), y up, z towards the viewer (south).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PartMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Linear RGBA.
    pub colors: Vec<[f32; 4]>,
    /// Three indices per triangle.
    pub indices: Vec<u32>,
}

impl PartMesh {
    /// Reads a binary glTF file (`.glb`). Positions are multiplied by
    /// `scale`. Textures are looked for relative to the file.
    pub fn load(path: &Path, scale: f32) -> Result<Self, ModelError> {
        let fail = |what: String| ModelError(format!("{}: {what}", path.display()));
        let bytes = std::fs::read(path).map_err(|error| fail(error.to_string()))?;
        let directory = path.parent().unwrap_or(Path::new("."));
        Self::from_glb(&bytes, scale, &mut |uri| {
            std::fs::read(directory.join(uri)).map_err(|error| format!("{uri}: {error}"))
        })
        .map_err(fail)
    }

    /// Reads a binary glTF file from memory. `read_file` returns the
    /// contents of a file the model refers to.
    fn from_glb(
        bytes: &[u8],
        scale: f32,
        read_file: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Self, String> {
        let gltf::Gltf { document, blob } =
            gltf::Gltf::from_slice(bytes).map_err(|error| error.to_string())?;
        let blob = blob.as_deref();

        // Decode each image at most once.
        let mut images: Vec<Option<Image>> = Vec::new();
        images.resize_with(document.images().len(), || None);

        let mut mesh = Self::default();
        let scene = document
            .default_scene()
            .or_else(|| document.scenes().next())
            .ok_or("the file has no scene")?;
        // Nodes with the transform of everything above them.
        let mut stack: Vec<(gltf::Node, Matrix)> =
            scene.nodes().map(|node| (node, IDENTITY)).collect();
        while let Some((node, above)) = stack.pop() {
            let matrix = multiply(&above, &node.transform().matrix());
            for child in node.children() {
                stack.push((child, matrix));
            }
            let Some(node_mesh) = node.mesh() else {
                continue;
            };
            for primitive in node_mesh.primitives() {
                if primitive.mode() != gltf::mesh::Mode::Triangles {
                    continue;
                }
                let reader = primitive.reader(|buffer| match buffer.source() {
                    gltf::buffer::Source::Bin => blob,
                    gltf::buffer::Source::Uri(_) => None,
                });
                let positions: Vec<[f32; 3]> = reader
                    .read_positions()
                    .ok_or("a primitive has no positions")?
                    .collect();
                let normals: Option<Vec<[f32; 3]>> = reader.read_normals().map(Iterator::collect);
                let uvs: Option<Vec<[f32; 2]>> = reader
                    .read_tex_coords(0)
                    .map(|uvs| uvs.into_f32().collect());

                let material = primitive.material().pbr_metallic_roughness();
                let factor = material.base_color_factor();
                let image = match material.base_color_texture() {
                    Some(info) => {
                        let source = info.texture().source();
                        let index = source.index();
                        if images[index].is_none() {
                            let png = match source.source() {
                                gltf::image::Source::Uri { uri, .. } => read_file(uri)?,
                                gltf::image::Source::View { view, .. } => {
                                    let data = blob.ok_or("an image is in a missing buffer")?;
                                    data.get(view.offset()..view.offset() + view.length())
                                        .ok_or("an image lies outside its buffer")?
                                        .to_vec()
                                }
                            };
                            images[index] = Some(Image::from_png(&png)?);
                        }
                        images[index].as_ref()
                    }
                    None => None,
                };

                // Primitives of one mesh often share a pool of vertices and
                // each use a part of it, so only the vertices a primitive
                // refers to are taken, in the order it first uses them.
                let indices: Vec<u32> = match reader.read_indices() {
                    Some(indices) => indices.into_u32().collect(),
                    None => (0..positions.len() as u32).collect(),
                };
                let mut new_index: Vec<Option<u32>> = vec![None; positions.len()];
                for index in indices {
                    let old = index as usize;
                    let Some(slot) = new_index.get_mut(old) else {
                        return Err("an index points past the vertices".into());
                    };
                    let index = match *slot {
                        Some(index) => index,
                        None => {
                            let index = u32::try_from(mesh.positions.len())
                                .map_err(|_| "too many vertices")?;
                            *slot = Some(index);
                            let moved = transform_point(&matrix, positions[old]);
                            mesh.positions.push(moved.map(|value| value * scale));
                            let normal = normals.as_ref().map_or([0.0, 1.0, 0.0], |all| all[old]);
                            mesh.normals.push(transform_direction(&matrix, normal));
                            let texel = match (image, &uvs) {
                                (Some(image), Some(uvs)) => image.at(uvs[old]),
                                _ => [1.0; 4],
                            };
                            mesh.colors.push([
                                factor[0] * texel[0],
                                factor[1] * texel[1],
                                factor[2] * texel[2],
                                1.0,
                            ]);
                            index
                        }
                    };
                    mesh.indices.push(index);
                }
            }
        }
        if mesh.indices.is_empty() {
            return Err("the model has no triangles".into());
        }
        mesh.indices.truncate(mesh.indices.len() / 3 * 3);
        Ok(mesh)
    }

    /// The number of triangles.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// The smallest and the largest coordinates, in metres.
    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        let mut low = [f32::INFINITY; 3];
        let mut high = [f32::NEG_INFINITY; 3];
        for position in &self.positions {
            for axis in 0..3 {
                low[axis] = low[axis].min(position[axis]);
                high[axis] = high[axis].max(position[axis]);
            }
        }
        (low, high)
    }
}

/// Why a model could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelError(String);

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot read the model {}", self.0)
    }
}

impl std::error::Error for ModelError {}

/// A matrix as glTF gives it: four columns.
type Matrix = [[f32; 4]; 4];

const IDENTITY: Matrix = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    let mut product = [[0.0; 4]; 4];
    for (column, out) in product.iter_mut().enumerate() {
        for (row, value) in out.iter_mut().enumerate() {
            *value = (0..4).map(|k| a[k][row] * b[column][k]).sum();
        }
    }
    product
}

fn transform_point(matrix: &Matrix, point: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|row| {
        matrix[0][row] * point[0]
            + matrix[1][row] * point[1]
            + matrix[2][row] * point[2]
            + matrix[3][row]
    })
}

/// Turns a normal with the matrix and makes it a unit vector again. Exact
/// for rotations and uniform scales, which is all the models here use.
fn transform_direction(matrix: &Matrix, direction: [f32; 3]) -> [f32; 3] {
    let turned: [f32; 3] = std::array::from_fn(|row| {
        matrix[0][row] * direction[0]
            + matrix[1][row] * direction[1]
            + matrix[2][row] * direction[2]
    });
    let length = turned.iter().map(|value| value * value).sum::<f32>().sqrt();
    if length > 0.0 {
        turned.map(|value| value / length)
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// A decoded texture: linear RGBA.
struct Image {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 4]>,
}

impl Image {
    fn from_png(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(|error| error.to_string())?;
        let size = reader
            .output_buffer_size()
            .ok_or("the image is too large")?;
        let mut data = vec![0; size];
        let frame = reader
            .next_frame(&mut data)
            .map_err(|error| error.to_string())?;
        let channels = match frame.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return Err("the image is still indexed".into()),
        };
        let (width, height) = (frame.width as usize, frame.height as usize);
        if width == 0 || height == 0 {
            return Err("the image is empty".into());
        }
        let pixels = data[..width * height * channels]
            .chunks_exact(channels)
            .map(|pixel| {
                let (red, green, blue) = if channels < 3 {
                    (pixel[0], pixel[0], pixel[0])
                } else {
                    (pixel[0], pixel[1], pixel[2])
                };
                [
                    srgb_to_linear(red),
                    srgb_to_linear(green),
                    srgb_to_linear(blue),
                    1.0,
                ]
            })
            .collect();
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// The texel at a texture coordinate, repeating outside `0..1`. The
    /// nearest texel is right for textures of plain swatches.
    fn at(&self, uv: [f32; 2]) -> [f32; 4] {
        let wrap = |value: f32, size: usize| {
            let inside = value - value.floor();
            ((inside * size as f32) as usize).min(size - 1)
        };
        let (column, row) = (wrap(uv[0], self.width), wrap(uv[1], self.height));
        self.pixels[row * self.width + column]
    }
}

fn srgb_to_linear(value: u8) -> f32 {
    let value = f32::from(value) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices_multiply_in_the_right_order() {
        let mut translate = IDENTITY;
        translate[3] = [1.0, 2.0, 3.0, 1.0];
        let mut double = IDENTITY;
        double[0][0] = 2.0;
        double[1][1] = 2.0;
        double[2][2] = 2.0;
        // Scale first, then move.
        let both = multiply(&translate, &double);
        assert_eq!(transform_point(&both, [1.0, 1.0, 1.0]), [3.0, 4.0, 5.0]);
        // Directions are not moved, and stay unit vectors.
        assert_eq!(transform_direction(&both, [0.0, 0.0, 1.0]), [0.0, 0.0, 1.0]);
    }

    #[test]
    fn srgb_is_made_linear() {
        assert_eq!(srgb_to_linear(0), 0.0);
        assert!((srgb_to_linear(255) - 1.0).abs() < 1e-6);
        assert!((srgb_to_linear(128) - 0.2158).abs() < 1e-3);
    }

    #[test]
    fn texels_are_looked_up_with_wrapping() {
        let image = Image {
            width: 2,
            height: 2,
            pixels: vec![[0.0; 4], [1.0; 4], [2.0; 4], [3.0; 4]],
        };
        assert_eq!(image.at([0.1, 0.1]), [0.0; 4]);
        assert_eq!(image.at([0.9, 0.1]), [1.0; 4]);
        assert_eq!(image.at([0.1, 0.9]), [2.0; 4]);
        assert_eq!(image.at([1.9, -0.1]), [3.0; 4]);
        assert_eq!(image.at([1.0, 1.0]), [0.0; 4]);
    }

    #[test]
    fn rubbish_is_rejected() {
        let mut none = |_: &str| Err("no files".to_owned());
        assert!(PartMesh::from_glb(b"not a model", 1.0, &mut none).is_err());
        assert!(PartMesh::load(Path::new("/nonexistent/model.glb"), 1.0).is_err());
    }
}
