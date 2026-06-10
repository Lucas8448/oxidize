use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::thread;

use crossbeam_channel::{unbounded, Receiver, Sender};
use rayon::prelude::*;

use crate::engine::block::Block;
use crate::engine::camera::Camera;
use crate::engine::chunk::{build_mesh_data, padded_index, Chunk, ChunkPos, CHUNK_SIZE, PADDED};
use crate::engine::constants::{
    blocks, MAX_CHUNK_RECEIVES_PER_FRAME, MAX_MESH_REBUILDS_PER_FRAME, MAX_NEW_CHUNKS_PER_FRAME,
    DEFAULT_RENDER_DISTANCE, WORLD_CHUNKS_Y,
};
use crate::engine::constants::noise;
use crate::engine::terrain::TerrainGenerator;

/// Manages the voxel world: chunk streaming, meshing, and rendering.
pub struct World {
    pub chunks: HashMap<(i32, i32, i32), Chunk>,
    pub render_distance: i32,
    pub last_player_chunk: (i32, i32, i32),

    // Threaded chunk generation. crossbeam channels are natively
    // multi-consumer - no Mutex around the receiver like std::mpsc needed.
    request_tx: Sender<ChunkPos>,
    result_rx: Receiver<(ChunkPos, Vec<Block>)>,
    pending_chunks: HashSet<(i32, i32, i32)>,
    _worker_handles: Vec<thread::JoinHandle<()>>,
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

impl World {
    pub fn new() -> Self {
        let (request_tx, request_rx) = unbounded::<ChunkPos>();
        let (result_tx, result_rx) = unbounded::<(ChunkPos, Vec<Block>)>();

        // The generator (noise permutation tables etc.) is built ONCE and
        // shared by all workers, instead of being rebuilt per chunk.
        let generator = Arc::new(TerrainGenerator::new(noise::SEED));

        let num_workers = thread::available_parallelism()
            .map(|p| p.get().saturating_sub(1).max(1))
            .unwrap_or(2);

        let mut handles = Vec::with_capacity(num_workers);
        for _ in 0..num_workers {
            let rx = request_rx.clone();
            let tx = result_tx.clone();
            let gen = Arc::clone(&generator);
            handles.push(thread::spawn(move || {
                while let Ok(pos) = rx.recv() {
                    let blocks = gen.generate(pos);
                    if tx.send((pos, blocks)).is_err() {
                        break;
                    }
                }
            }));
        }

        Self {
            chunks: HashMap::new(),
            render_distance: DEFAULT_RENDER_DISTANCE,
            last_player_chunk: (i32::MAX, i32::MAX, i32::MAX),
            request_tx,
            result_rx,
            pending_chunks: HashSet::new(),
            _worker_handles: handles,
        }
    }

    #[allow(dead_code)]
    pub fn set_render_distance(&mut self, radius: i32) {
        self.render_distance = radius.max(1);
    }

    #[allow(dead_code)]
    pub fn get_render_distance(&self) -> i32 {
        self.render_distance
    }

    /// Returns the number of loaded chunks.
    #[allow(dead_code)]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    pub fn update_chunks(&mut self, player_pos: glam::Vec3) {
        let player_chunk_x = (player_pos.x / (CHUNK_SIZE as f32)).floor() as i32;
        let player_chunk_z = (player_pos.z / (CHUNK_SIZE as f32)).floor() as i32;

        let current_chunk = (player_chunk_x, 0, player_chunk_z);
        let moved = current_chunk != self.last_player_chunk;
        if moved {
            self.last_player_chunk = current_chunk;
        }

        let rd = self.render_distance;
        let rd_sq = rd * rd;

        // ---- Receive completed chunks from worker threads ----
        let mut received = 0;
        while received < MAX_CHUNK_RECEIVES_PER_FRAME {
            let Ok((pos, block_data)) = self.result_rx.try_recv() else { break };
            let key = (pos.x, pos.y, pos.z);
            self.pending_chunks.remove(&key);

            let dx = pos.x - player_chunk_x;
            let dz = pos.z - player_chunk_z;
            if dx * dx + dz * dz <= rd_sq {
                let mut chunk = Chunk::new(pos);
                chunk.blocks = block_data;
                chunk.dirty = true;
                self.chunks.insert(key, chunk);

                // New block data affects neighbor meshes (face culling and AO
                // read a 1-block border), so mark all 26 neighbors dirty.
                for oy in -1..=1 {
                    for oz in -1..=1 {
                        for ox in -1..=1 {
                            if ox == 0 && oy == 0 && oz == 0 { continue; }
                            if let Some(n) = self.chunks.get_mut(&(key.0 + ox, key.1 + oy, key.2 + oz)) {
                                n.dirty = true;
                            }
                        }
                    }
                }
            }
            received += 1;
        }

        // ---- Request missing chunks in a circular region, closest first ----
        let mut to_request: Vec<(i32, i32, i32, i32)> = Vec::new();
        for cz in (player_chunk_z - rd)..=(player_chunk_z + rd) {
            for cx in (player_chunk_x - rd)..=(player_chunk_x + rd) {
                let dx = cx - player_chunk_x;
                let dz = cz - player_chunk_z;
                let dist_sq = dx * dx + dz * dz;
                if dist_sq > rd_sq { continue; } // circular load region
                for cy in 0..WORLD_CHUNKS_Y {
                    let key = (cx, cy, cz);
                    if !self.chunks.contains_key(&key) && !self.pending_chunks.contains(&key) {
                        to_request.push((cx, cy, cz, dist_sq));
                    }
                }
            }
        }
        to_request.sort_unstable_by_key(|&(_, _, _, d)| d);

        for (cx, cy, cz, _) in to_request.into_iter().take(MAX_NEW_CHUNKS_PER_FRAME) {
            self.pending_chunks.insert((cx, cy, cz));
            let _ = self.request_tx.send(ChunkPos { x: cx, y: cy, z: cz });
        }

        // ---- Unload chunks far outside the render distance ----
        if moved {
            let unload = rd + 2;
            let unload_sq = unload * unload;
            self.chunks.retain(|(cx, _cy, cz), _| {
                let dx = cx - player_chunk_x;
                let dz = cz - player_chunk_z;
                dx * dx + dz * dz <= unload_sq
            });
            self.pending_chunks.retain(|(cx, _cy, cz)| {
                let dx = cx - player_chunk_x;
                let dz = cz - player_chunk_z;
                dx * dx + dz * dz <= unload_sq
            });
        }
    }

    /// Rebuild meshes for dirty chunks, closest first.
    /// Snapshots are gathered single-threaded (cheap copies), the actual
    /// mesh building is fanned out across the rayon thread pool, and the
    /// GL upload happens back on this (main) thread.
    pub fn rebuild_dirty(&mut self) {
        let cam_chunk = self.last_player_chunk;

        let mut dirty_keys: Vec<(i32, i32, i32)> = self
            .chunks
            .iter()
            .filter_map(|(k, c)| if c.dirty { Some(*k) } else { None })
            .collect();
        if dirty_keys.is_empty() {
            return;
        }

        dirty_keys.sort_unstable_by_key(|&(cx, cy, cz)| {
            let dx = cx - cam_chunk.0;
            let dy = cy;
            let dz = cz - cam_chunk.2;
            dx * dx + dy * dy + dz * dz
        });
        dirty_keys.truncate(MAX_MESH_REBUILDS_PER_FRAME);

        // 1) Snapshot: padded 34^3 copies of each chunk + neighbor borders
        let snapshots: Vec<((i32, i32, i32), Vec<Block>)> = dirty_keys
            .iter()
            .map(|&key| (key, self.gather_padded(key)))
            .collect();

        // 2) Mesh in parallel (pure CPU work)
        let results: Vec<((i32, i32, i32), _, _)> = snapshots
            .into_par_iter()
            .map(|(key, padded)| {
                let (opaque, transparent) = build_mesh_data(&padded);
                (key, opaque, transparent)
            })
            .collect();

        // 3) Upload on the main thread (GL context)
        for (key, opaque, transparent) in results {
            if let Some(chunk) = self.chunks.get_mut(&key) {
                chunk.upload_mesh(opaque, transparent);
            }
        }
    }

    /// Build a padded (34^3) snapshot of a chunk plus a 1-block border from
    /// all 26 neighbors. Direct slice writes - no hashing during meshing.
    fn gather_padded(&self, key: (i32, i32, i32)) -> Vec<Block> {
        let mut padded = vec![Block::Air; PADDED * PADDED * PADDED];
        let size = CHUNK_SIZE as i32;

        let axis_range = |o: i32| -> std::ops::Range<i32> {
            match o {
                -1 => -1..0,
                0 => 0..size,
                _ => size..size + 1,
            }
        };

        for oy in -1..=1 {
            for oz in -1..=1 {
                for ox in -1..=1 {
                    let nkey = (key.0 + ox, key.1 + oy, key.2 + oz);
                    let neighbor = if ox == 0 && oy == 0 && oz == 0 {
                        self.chunks.get(&key)
                    } else {
                        self.chunks.get(&nkey)
                    };

                    match neighbor {
                        Some(c) => {
                            for dy in axis_range(oy) {
                                for dz in axis_range(oz) {
                                    for dx in axis_range(ox) {
                                        let b = c.get_block(
                                            (dx - ox * size) as usize,
                                            (dy - oy * size) as usize,
                                            (dz - oz * size) as usize,
                                        );
                                        padded[padded_index(dx, dy, dz)] = b;
                                    }
                                }
                            }
                        }
                        None => {
                            // Below the world: pretend solid stone so the
                            // never-visible undersides of bedrock are culled.
                            if nkey.1 < 0 {
                                for dz in axis_range(oz) {
                                    for dx in axis_range(ox) {
                                        padded[padded_index(dx, -1, dz)] =
                                            Block::Solid(blocks::STONE);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        padded
    }

    pub fn render_chunks(&mut self, camera: &Camera, shader: &crate::engine::shader::ShaderProgram) {
        let frustum = camera.frustum();
        let chunk_size_f = CHUNK_SIZE as f32;
        let cam_pos = camera.position;

        // Frustum-cull FIRST, then sort only what survives.
        let mut opaque_visible: Vec<(glam::Vec3, &crate::engine::mesh::Mesh, f32)> = Vec::new();
        let mut transparent_visible: Vec<(glam::Vec3, &crate::engine::mesh::Mesh, f32)> = Vec::new();

        for ((cx, cy, cz), chunk) in self.chunks.iter() {
            if chunk.mesh.is_none() && chunk.transparent_mesh.is_none() {
                continue;
            }
            let origin = glam::vec3(
                *cx as f32 * chunk_size_f,
                *cy as f32 * chunk_size_f,
                *cz as f32 * chunk_size_f,
            );
            let max = origin + glam::Vec3::splat(chunk_size_f);
            if !frustum.contains_aabb(origin, max) {
                continue;
            }
            let dist_sq = (origin + glam::Vec3::splat(chunk_size_f * 0.5) - cam_pos).length_squared();

            if let Some(mesh) = chunk.mesh.as_ref() {
                opaque_visible.push((origin, mesh, dist_sq));
            }
            if let Some(mesh) = chunk.transparent_mesh.as_ref() {
                transparent_visible.push((origin, mesh, dist_sq));
            }
        }

        // Opaque front-to-back (early-z), transparent back-to-front (blending)
        opaque_visible.sort_unstable_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
        transparent_visible.sort_unstable_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

        unsafe {
            for (origin, mesh, _) in &opaque_visible {
                let model = glam::Mat4::from_translation(*origin);
                shader.set_mat4("uModel", &model);
                mesh.draw();
            }

            if !transparent_visible.is_empty() {
                gl::Enable(gl::BLEND);
                gl::BlendFunc(gl::SRC_ALPHA, gl::ONE_MINUS_SRC_ALPHA);
                gl::DepthMask(gl::FALSE);

                for (origin, mesh, _) in &transparent_visible {
                    let model = glam::Mat4::from_translation(*origin);
                    shader.set_mat4("uModel", &model);
                    mesh.draw();
                }

                gl::DepthMask(gl::TRUE);
                gl::Disable(gl::BLEND);
            }
        }
    }
}
