use crate::engine::block::Block;
use crate::engine::constants::blocks;
use crate::engine::mesh::{Mesh, MeshData};
use crate::engine::texture::{block_textures, get_tile_uvs};

/// Chunk edge length in blocks. 32^3 chunks mean 64x fewer chunks (and draw
/// calls, hash lookups, channel messages) than the old 8^3 layout.
pub const CHUNK_SIZE: usize = 32;

/// Padded snapshot dimension: chunk + 1-block border from all 26 neighbors.
/// Meshing reads from this flat array directly - no hashing, no closures.
pub const PADDED: usize = CHUNK_SIZE + 2;

#[inline(always)]
fn index(x: usize, y: usize, z: usize) -> usize {
    (y * CHUNK_SIZE * CHUNK_SIZE) + (z * CHUNK_SIZE) + x
}

/// Index into a padded snapshot. Coordinates are chunk-local in [-1, CHUNK_SIZE].
#[inline(always)]
pub fn padded_index(x: i32, y: i32, z: i32) -> usize {
    (((y + 1) as usize * PADDED) + (z + 1) as usize) * PADDED + (x + 1) as usize
}

/// Blocks rendered in the alpha-blended transparent pass.
#[inline(always)]
fn is_transparent(block: Block) -> bool {
    matches!(
        block,
        Block::Solid(blocks::WATER)
            | Block::Solid(blocks::ICE)
            | Block::Solid(blocks::LEAVES)
            | Block::Solid(blocks::SPRUCE_LEAVES)
    )
}

/// Blocks that occlude ambient light. Leaves count (gives tree canopies
/// depth); water and ice do not.
#[inline(always)]
fn occludes_ao(block: Block) -> bool {
    match block {
        Block::Air => false,
        Block::Solid(id) => id != blocks::WATER && id != blocks::ICE,
    }
}

/// Get the texture tile index and alpha for a block face
fn get_block_texture(block_id: u8, _dx: i32, dy: i32, _dz: i32) -> (u32, f32) {
    match block_id {
        blocks::GRASS => {
            if dy > 0 {
                (block_textures::GRASS_TOP, 1.0)
            } else if dy < 0 {
                (block_textures::DIRT, 1.0)
            } else {
                (block_textures::GRASS_SIDE, 1.0)
            }
        }
        blocks::DIRT => (block_textures::DIRT, 1.0),
        blocks::STONE => (block_textures::STONE, 1.0),
        blocks::BEDROCK => (block_textures::BEDROCK, 1.0),
        blocks::WATER => (block_textures::WATER, 0.78),
        blocks::SAND => (block_textures::SAND, 1.0),
        blocks::GRAVEL => (block_textures::GRAVEL, 1.0),
        blocks::SNOW => (block_textures::SNOW, 1.0),
        blocks::SANDSTONE => (block_textures::SANDSTONE, 1.0),
        blocks::MUD => (block_textures::MUD, 1.0),
        blocks::DRY_GRASS => {
            if dy < 0 {
                (block_textures::DIRT, 1.0)
            } else {
                (block_textures::DRY_GRASS, 1.0)
            }
        }
        blocks::PODZOL => {
            if dy < 0 {
                (block_textures::DIRT, 1.0)
            } else {
                (block_textures::PODZOL, 1.0)
            }
        }
        blocks::ICE => (block_textures::ICE, 0.88),
        blocks::CLAY => (block_textures::CLAY, 1.0),
        blocks::LOG => (block_textures::LOG, 1.0),
        blocks::LEAVES => (block_textures::LEAVES, 1.0),
        blocks::BIRCH_LOG => (block_textures::BIRCH_LOG, 1.0),
        blocks::SPRUCE_LOG => (block_textures::SPRUCE_LOG, 1.0),
        blocks::SPRUCE_LEAVES => (block_textures::SPRUCE_LEAVES, 1.0),
        _ => (block_textures::MISSING, 1.0),
    }
}

/// Position of a chunk in chunk coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// A cubic section of the world containing blocks.
pub struct Chunk {
    pub pos: ChunkPos,
    pub blocks: Vec<Block>,
    pub mesh: Option<Mesh>,
    pub transparent_mesh: Option<Mesh>,
    pub dirty: bool,
}

impl Chunk {
    pub fn new(pos: ChunkPos) -> Self {
        Self {
            pos,
            blocks: vec![Block::Air; CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE],
            mesh: None,
            transparent_mesh: None,
            dirty: true,
        }
    }

    #[allow(dead_code)]
    pub fn set_block(&mut self, x: usize, y: usize, z: usize, b: Block) {
        self.blocks[index(x, y, z)] = b;
        self.dirty = true;
    }

    pub fn get_block(&self, x: usize, y: usize, z: usize) -> Block {
        self.blocks[index(x, y, z)]
    }
}

// Face definitions: (dx, dy, dz, shade, 4 CCW corners as 0/1 offsets, 4 UVs)
// Corner offsets are relative to the block min corner; the UV table matches
// the original orientation per face.
type Corner = [i32; 3];

struct FaceDef {
    dir: [i32; 3],
    shade: f32,
    corners: [Corner; 4],
    uvs: [[u8; 2]; 4], // 0 => min, 1 => max (resolved against tile UVs)
}

const FACES: [FaceDef; 6] = [
    // Left (-X)
    FaceDef {
        dir: [-1, 0, 0],
        shade: 0.65,
        corners: [[0, 0, 0], [0, 0, 1], [0, 1, 1], [0, 1, 0]],
        uvs: [[1, 1], [0, 1], [0, 0], [1, 0]],
    },
    // Right (+X)
    FaceDef {
        dir: [1, 0, 0],
        shade: 0.65,
        corners: [[1, 0, 1], [1, 0, 0], [1, 1, 0], [1, 1, 1]],
        uvs: [[1, 1], [0, 1], [0, 0], [1, 0]],
    },
    // Bottom (-Y)
    FaceDef {
        dir: [0, -1, 0],
        shade: 0.5,
        corners: [[0, 0, 0], [1, 0, 0], [1, 0, 1], [0, 0, 1]],
        uvs: [[0, 0], [1, 0], [1, 1], [0, 1]],
    },
    // Top (+Y)
    FaceDef {
        dir: [0, 1, 0],
        shade: 1.0,
        corners: [[0, 1, 1], [1, 1, 1], [1, 1, 0], [0, 1, 0]],
        uvs: [[0, 1], [1, 1], [1, 0], [0, 0]],
    },
    // Back (-Z)
    FaceDef {
        dir: [0, 0, -1],
        shade: 0.8,
        corners: [[1, 0, 0], [0, 0, 0], [0, 1, 0], [1, 1, 0]],
        uvs: [[1, 1], [0, 1], [0, 0], [1, 0]],
    },
    // Front (+Z)
    FaceDef {
        dir: [0, 0, 1],
        shade: 0.8,
        corners: [[0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]],
        uvs: [[0, 1], [1, 1], [1, 0], [0, 0]],
    },
];

/// Ambient occlusion brightness per AO level (0 = fully occluded corner).
const AO_CURVE: [f32; 4] = [0.55, 0.72, 0.87, 1.0];

/// Compute the AO level (0..=3) for one face vertex.
/// `bx,by,bz` is the block position (local coords), `n` the face normal,
/// `corner` the vertex corner offsets (0/1 per axis).
#[inline]
fn vertex_ao(padded: &[Block], bx: i32, by: i32, bz: i32, n: [i32; 3], corner: Corner) -> u8 {
    // The two tangent axes of the face plane
    let axis = if n[0] != 0 { 0 } else if n[1] != 0 { 1 } else { 2 };
    let (u_axis, v_axis) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };

    let du = if corner[u_axis] == 1 { 1 } else { -1 };
    let dv = if corner[v_axis] == 1 { 1 } else { -1 };

    // Cell on the open side of the face
    let ox = bx + n[0];
    let oy = by + n[1];
    let oz = bz + n[2];

    let mut s1 = [ox, oy, oz];
    s1[u_axis] += du;
    let mut s2 = [ox, oy, oz];
    s2[v_axis] += dv;
    let mut c = [ox, oy, oz];
    c[u_axis] += du;
    c[v_axis] += dv;

    let occ = |p: [i32; 3]| occludes_ao(padded[padded_index(p[0], p[1], p[2])]) as u8;
    let (s1, s2, c) = (occ(s1), occ(s2), occ(c));

    if s1 == 1 && s2 == 1 {
        0
    } else {
        3 - (s1 + s2 + c)
    }
}

/// Build mesh data (opaque + transparent) from a padded 34^3 block snapshot.
/// Pure CPU work - safe to run on any thread. Output is an indexed mesh with
/// compact 7-float vertices: pos(3) + uv(2) + light(1) + alpha(1).
pub fn build_mesh_data(padded: &[Block]) -> (MeshData, MeshData) {
    let mut opaque = MeshData::default();
    let mut transparent = MeshData::default();

    for y in 0..CHUNK_SIZE as i32 {
        for z in 0..CHUNK_SIZE as i32 {
            for x in 0..CHUNK_SIZE as i32 {
                let current = padded[padded_index(x, y, z)];
                let block_id = match current {
                    Block::Air => continue,
                    Block::Solid(id) => id,
                };
                let current_transparent = is_transparent(current);
                // Water/ice surfaces look wrong with darkened corners
                let receives_ao = !matches!(block_id, blocks::WATER | blocks::ICE);

                for face in FACES.iter() {
                    let [dx, dy, dz] = face.dir;
                    let neighbor = padded[padded_index(x + dx, y + dy, z + dz)];
                    let neighbor_transparent = is_transparent(neighbor);

                    let visible = if current_transparent {
                        // Show against air, or a *different* transparent block
                        // (e.g. water against ice), never against itself.
                        neighbor.is_air()
                            || (neighbor_transparent && neighbor != current)
                    } else {
                        neighbor.is_air() || neighbor_transparent
                    };
                    if !visible { continue; }

                    let (tile_idx, alpha) = get_block_texture(block_id, dx, dy, dz);
                    let (u_min, v_min, u_max, v_max) = get_tile_uvs(tile_idx);

                    // Per-vertex AO
                    let mut ao = [3u8; 4];
                    if receives_ao {
                        for (i, corner) in face.corners.iter().enumerate() {
                            ao[i] = vertex_ao(padded, x, y, z, face.dir, *corner);
                        }
                    }

                    let out = if current_transparent { &mut transparent } else { &mut opaque };
                    let base = (out.vertices.len() / 7) as u32;

                    for (i, corner) in face.corners.iter().enumerate() {
                        let px = (x + corner[0]) as f32;
                        let py = (y + corner[1]) as f32;
                        let pz = (z + corner[2]) as f32;
                        let u = if face.uvs[i][0] == 0 { u_min } else { u_max };
                        let v = if face.uvs[i][1] == 0 { v_min } else { v_max };
                        let light = face.shade * AO_CURVE[ao[i] as usize];
                        out.vertices.extend_from_slice(&[px, py, pz, u, v, light, alpha]);
                    }

                    // Flip the quad diagonal when needed so AO interpolates
                    // without the classic anisotropy artifact: split along
                    // the diagonal with the smaller AO sum.
                    if ao[0] + ao[2] <= ao[1] + ao[3] {
                        out.indices.extend_from_slice(&[
                            base, base + 1, base + 2,
                            base, base + 2, base + 3,
                        ]);
                    } else {
                        out.indices.extend_from_slice(&[
                            base + 1, base + 2, base + 3,
                            base + 1, base + 3, base,
                        ]);
                    }
                }
            }
        }
    }

    (opaque, transparent)
}

impl Chunk {
    /// Upload freshly built mesh data to the GPU (main thread only).
    pub fn upload_mesh(&mut self, opaque: MeshData, transparent: MeshData) {
        self.mesh = if opaque.indices.is_empty() { None } else { Some(Mesh::from_data(&opaque)) };
        self.transparent_mesh = if transparent.indices.is_empty() {
            None
        } else {
            Some(Mesh::from_data(&transparent))
        };
        self.dirty = false;
    }
}
