//! Plain mesh data.

/// A triangle mesh with one colour per vertex.
///
/// Positions are relative to the origin of the chunk the mesh belongs to,
/// in render axes: x east, y up, z south.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MeshData {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Linear RGBA.
    pub colors: Vec<[f32; 4]>,
    /// Three indices per triangle, counter-clockwise seen from the front.
    pub indices: Vec<u32>,
}

impl MeshData {
    /// Adds a vertex and returns its index.
    pub(crate) fn push_vertex(
        &mut self,
        position: [f32; 3],
        normal: [f32; 3],
        color: [f32; 4],
    ) -> u32 {
        let index = self.positions.len() as u32;
        self.positions.push(position);
        self.normals.push(normal);
        self.colors.push(color);
        index
    }

    /// Adds the quad `a b c d` (in order around its edge) as two triangles.
    pub(crate) fn push_quad(&mut self, a: u32, b: u32, c: u32, d: u32) {
        self.indices.extend_from_slice(&[a, b, c, a, c, d]);
    }

    /// The number of triangles.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// The geometric normal of each triangle, not normalized. Its length is
    /// twice the triangle's area.
    pub fn face_normals(&self) -> impl Iterator<Item = [f32; 3]> + '_ {
        self.indices.as_chunks::<3>().0.iter().map(|triangle| {
            let [a, b, c] = triangle.map(|index| self.positions[index as usize]);
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ]
        })
    }
}

/// A unit vector in the direction of `v`, or straight up if `v` is zero.
pub(crate) fn normalize(v: [f64; 3]) -> [f32; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if length > 0.0 {
        [
            (v[0] / length) as f32,
            (v[1] / length) as f32,
            (v[2] / length) as f32,
        ]
    } else {
        [0.0, 1.0, 0.0]
    }
}
