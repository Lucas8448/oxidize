//! Terrain generation, decoupled from world streaming.
//!
//! Performance strategy:
//! - Noise generators are built ONCE and shared across worker threads
//!   (previously ~15 Perlin permutation tables were rebuilt per chunk).
//! - Climate noise (temperature / humidity / continentalness) is sampled on a
//!   coarse 4-block lattice and bilinearly interpolated => ~16x fewer calls.
//!   Interpolating the biome height modifier across the lattice also gives
//!   smooth biome transitions for free.
//! - Cave noise (5 3D fields) is sampled on a coarse 4-block 3D lattice and
//!   trilinearly interpolated => ~64x fewer calls.
//! - Per-column data (surface height, biome) is computed once and reused by
//!   terrain fill, tree placement, and cave carving.
//! - Chunks entirely above terrain and sea level early-out as pure air.
//! - Tree placement uses integer hashing (no noise calls) with guaranteed
//!   spacing via local-maximum selection.

use ::noise::{NoiseFn, Perlin};

use crate::engine::block::Block;
use crate::engine::chunk::{ChunkPos, CHUNK_SIZE};
use crate::engine::constants::{blocks, noise, Biome};

/// Margin (in blocks) around the chunk for which column data is computed,
/// so trees rooted outside the chunk can still place blocks inside it.
const TREE_MARGIN: i32 = 3;
/// Column cache dimension (chunk + margin on both sides).
const COL_DIM: usize = CHUNK_SIZE + 2 * TREE_MARGIN as usize;

/// Climate lattice: origin at -4 local, 4-block spacing, 12x12 points
/// covers local range [-4, 40] which contains [-3, 38).
const CLIMATE_ORIGIN: i32 = -(noise::CLIMATE_GRID_STEP as i32);
const CLIMATE_DIM: usize = COL_DIM / noise::CLIMATE_GRID_STEP + 3;

/// Cave lattice: 4-block spacing across the 32^3 chunk => 9x9x9 points.
const CAVE_DIM: usize = CHUNK_SIZE / noise::CAVE_GRID_STEP + 1;

struct ColumnData {
    surface_y: i32,
    biome: Biome,
}

/// All noise generators, constructed once and shared between workers.
pub struct TerrainGenerator {
    terrain: Perlin,
    detail: Perlin,
    cave: Perlin,
    spaghetti1: Perlin,
    spaghetti2: Perlin,
    temperature: [Perlin; 3],
    humidity: [Perlin; 3],
    continentalness: [Perlin; 3],
}

impl TerrainGenerator {
    pub fn new(seed: u32) -> Self {
        Self {
            terrain: Perlin::new(seed),
            detail: Perlin::new(seed.wrapping_add(1)),
            cave: Perlin::new(seed.wrapping_add(2)),
            spaghetti1: Perlin::new(seed.wrapping_add(3)),
            spaghetti2: Perlin::new(seed.wrapping_add(4)),
            temperature: [
                Perlin::new(seed.wrapping_add(100)),
                Perlin::new(seed.wrapping_add(103)),
                Perlin::new(seed.wrapping_add(106)),
            ],
            humidity: [
                Perlin::new(seed.wrapping_add(101)),
                Perlin::new(seed.wrapping_add(104)),
                Perlin::new(seed.wrapping_add(107)),
            ],
            continentalness: [
                Perlin::new(seed.wrapping_add(102)),
                Perlin::new(seed.wrapping_add(105)),
                Perlin::new(seed.wrapping_add(108)),
            ],
        }
    }

    /// Generate the block data for one 32^3 chunk.
    pub fn generate(&self, pos: ChunkPos) -> Vec<Block> {
        let base_x = pos.x * CHUNK_SIZE as i32;
        let base_y = pos.y * CHUNK_SIZE as i32;
        let base_z = pos.z * CHUNK_SIZE as i32;

        // ---- Pass 1: column data (surface height + biome), chunk + margin ----
        let climate = self.sample_climate_grid(base_x, base_z);
        let mut columns: Vec<ColumnData> = Vec::with_capacity(COL_DIM * COL_DIM);
        let mut max_surface = i32::MIN;

        for lz in -TREE_MARGIN..(CHUNK_SIZE as i32 + TREE_MARGIN) {
            for lx in -TREE_MARGIN..(CHUNK_SIZE as i32 + TREE_MARGIN) {
                let fx = (base_x + lx) as f64;
                let fz = (base_z + lz) as f64;

                // Full-resolution terrain height (2D fbm) per column
                let height = fbm2(&self.terrain, fx, fz, noise::TERRAIN_SCALE,
                                  noise::TERRAIN_OCTAVES, noise::TERRAIN_PERSISTENCE);
                let detail = self.detail.get([fx * noise::DETAIL_SCALE, fz * noise::DETAIL_SCALE]);

                // Interpolated climate + smoothly blended biome height modifier
                let (temp, humid, cont, height_mod) = climate.sample(lx, lz);

                let modified = height + height_mod * 0.35;

                // Ocean shaping: low continentalness pulls terrain down so
                // ocean basins genuinely fill with water (the biome height
                // modifier alone rarely got below sea level). `cont` is
                // bilinearly interpolated, so shorelines slope smoothly.
                let ocean_off = (cont - noise::OCEAN_CONT_THRESHOLD).min(0.0) * noise::OCEAN_DEPTH;

                let surface_y = (noise::BASE_HEIGHT
                    + (modified * noise::TERRAIN_HEIGHT) as i32
                    + (detail * noise::DETAIL_HEIGHT) as i32
                    + ocean_off as i32)
                    .clamp(1, CHUNK_SIZE as i32 * crate::engine::constants::WORLD_CHUNKS_Y - 4);

                let biome = Biome::from_climate(temp, humid, cont, surface_y, noise::SEA_LEVEL);
                if surface_y > max_surface { max_surface = surface_y; }
                columns.push(ColumnData { surface_y, biome });
            }
        }

        // ---- Early out: chunk entirely above terrain, trees, and water ----
        // Tallest tree reaches surface + 8; +12 gives comfortable headroom.
        if base_y > max_surface + 12 && base_y > noise::SEA_LEVEL {
            return vec![Block::Air; CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE];
        }

        let mut data = vec![Block::Air; CHUNK_SIZE * CHUNK_SIZE * CHUNK_SIZE];

        // ---- Pass 2: fill terrain columns ----
        for z in 0..CHUNK_SIZE {
            for x in 0..CHUNK_SIZE {
                let col = &columns[col_idx(x as i32, z as i32)];
                let surface_y = col.surface_y;
                let biome = col.biome;
                let gx = base_x + x as i32;
                let gz = base_z + z as i32;

                for y in 0..CHUNK_SIZE {
                    let world_y = base_y + y as i32;

                    if world_y > surface_y {
                        // Above terrain: water up to sea level (ice caps in tundra)
                        if world_y <= noise::SEA_LEVEL {
                            let b = if biome == Biome::Tundra && world_y == noise::SEA_LEVEL {
                                blocks::ICE
                            } else {
                                blocks::WATER
                            };
                            data[block_idx(x, y, z)] = Block::Solid(b);
                        }
                        continue;
                    }

                    let depth = surface_y - world_y;
                    let id = if world_y == 0 {
                        blocks::BEDROCK
                    } else if world_y < noise::BEDROCK_LAYERS {
                        // Ragged bedrock via integer hash (no noise call)
                        let chance = (noise::BEDROCK_LAYERS - world_y) as f64
                            / noise::BEDROCK_LAYERS as f64;
                        if hash01_3(gx, world_y, gz, noise::SEED) < chance {
                            blocks::BEDROCK
                        } else {
                            blocks::STONE
                        }
                    } else if depth == 0 {
                        biome.surface_block()
                    } else if depth <= noise::DIRT_DEPTH {
                        biome.subsurface_block()
                    } else {
                        blocks::STONE
                    };
                    data[block_idx(x, y, z)] = Block::Solid(id);
                }
            }
        }

        // ---- Pass 3: trees (hash-based, deterministic across chunk borders) ----
        self.place_trees(&mut data, &columns, base_x, base_y, base_z);

        // ---- Pass 4: caves (trilinearly interpolated 3D noise) ----
        if base_y <= max_surface {
            self.carve_caves(&mut data, &columns, base_x, base_y, base_z);
        }

        data
    }

    /// Sample temperature / humidity / continentalness / biome height modifier
    /// on a coarse lattice around the chunk.
    fn sample_climate_grid(&self, base_x: i32, base_z: i32) -> ClimateGrid {
        let step = noise::CLIMATE_GRID_STEP as f64;
        let mut grid = ClimateGrid {
            temp: [0.0; CLIMATE_DIM * CLIMATE_DIM],
            humid: [0.0; CLIMATE_DIM * CLIMATE_DIM],
            cont: [0.0; CLIMATE_DIM * CLIMATE_DIM],
            height_mod: [0.0; CLIMATE_DIM * CLIMATE_DIM],
        };

        for gz in 0..CLIMATE_DIM {
            for gx in 0..CLIMATE_DIM {
                let fx = (base_x + CLIMATE_ORIGIN) as f64 + gx as f64 * step;
                let fz = (base_z + CLIMATE_ORIGIN) as f64 + gz as f64 * step;

                let temp = fbm2(&self.temperature[0], fx, fz, noise::TEMPERATURE_SCALE, 3, 0.5)
                    * noise::BIOME_WEIGHT_PRIMARY
                    + fbm2(&self.temperature[1], fx, fz, noise::TEMPERATURE_SCALE_2, 2, 0.5)
                        * noise::BIOME_WEIGHT_SECONDARY
                    + fbm2(&self.temperature[2], fx, fz, noise::TEMPERATURE_SCALE_3, 2, 0.4)
                        * noise::BIOME_WEIGHT_TERTIARY;
                let humid = fbm2(&self.humidity[0], fx, fz, noise::HUMIDITY_SCALE, 3, 0.5)
                    * noise::BIOME_WEIGHT_PRIMARY
                    + fbm2(&self.humidity[1], fx, fz, noise::HUMIDITY_SCALE_2, 2, 0.5)
                        * noise::BIOME_WEIGHT_SECONDARY
                    + fbm2(&self.humidity[2], fx, fz, noise::HUMIDITY_SCALE_3, 2, 0.4)
                        * noise::BIOME_WEIGHT_TERTIARY;
                let cont = fbm2(&self.continentalness[0], fx, fz, noise::CONTINENTALNESS_SCALE, 4, 0.6)
                    * noise::BIOME_WEIGHT_PRIMARY
                    + fbm2(&self.continentalness[1], fx, fz, noise::CONTINENTALNESS_SCALE_2, 2, 0.5)
                        * noise::BIOME_WEIGHT_SECONDARY
                    + fbm2(&self.continentalness[2], fx, fz, noise::CONTINENTALNESS_SCALE_3, 2, 0.4)
                        * noise::BIOME_WEIGHT_TERTIARY;

                // Approximate height at this lattice point (cheap, 3 octaves)
                // only to classify the biome for its height modifier.
                let approx = fbm2(&self.terrain, fx, fz, noise::TERRAIN_SCALE, 3, 0.5);
                let approx_y = noise::BASE_HEIGHT + (approx * noise::TERRAIN_HEIGHT) as i32;
                let biome = Biome::from_climate(temp, humid, cont, approx_y, noise::SEA_LEVEL);

                let i = gz * CLIMATE_DIM + gx;
                grid.temp[i] = temp;
                grid.humid[i] = humid;
                grid.cont[i] = cont;
                grid.height_mod[i] = biome.height_modifier();
            }
        }
        grid
    }

    /// Sample one of the 5 cave noise fields at a world position.
    /// Single source of truth shared by the chunk lattice fill and the
    /// per-point `is_carved` check, so they always agree.
    fn cave_field(&self, which: usize, fx: f64, fy: f64, fz: f64) -> f32 {
        let v = match which {
            0 => self.cave.get([
                fx * noise::CAVE_SCALE,
                fy * noise::CAVE_SCALE * 0.5,
                fz * noise::CAVE_SCALE,
            ]),
            1 => self.spaghetti1.get([
                fx * noise::SPAGHETTI_SCALE,
                fy * noise::SPAGHETTI_SCALE,
                fz * noise::SPAGHETTI_SCALE,
            ]),
            2 => self.spaghetti2.get([
                fx * noise::SPAGHETTI_SCALE + 500.0,
                fy * noise::SPAGHETTI_SCALE,
                fz * noise::SPAGHETTI_SCALE + 500.0,
            ]),
            3 => self.spaghetti1.get([
                fx * noise::SPAGHETTI2_SCALE + 1000.0,
                fy * noise::SPAGHETTI2_SCALE,
                fz * noise::SPAGHETTI2_SCALE + 1000.0,
            ]),
            _ => self.spaghetti2.get([
                fx * noise::SPAGHETTI2_SCALE + 1500.0,
                fy * noise::SPAGHETTI2_SCALE,
                fz * noise::SPAGHETTI2_SCALE + 1500.0,
            ]),
        };
        v as f32
    }

    /// Would the cave system carve the block at this WORLD position?
    /// Trilinearly interpolates on the same global 4-block lattice that
    /// `carve_caves` uses (chunk size is a multiple of the step, so lattice
    /// points are globally aligned and every chunk computes the same answer).
    /// Used to keep trees off carved ground - including across chunk borders.
    fn is_carved(&self, gx: i32, gy: i32, gz: i32) -> bool {
        if gy < noise::CAVE_MIN_Y {
            return false;
        }
        let step = noise::CAVE_GRID_STEP as i32;
        let x0 = gx.div_euclid(step) * step;
        let y0 = gy.div_euclid(step) * step;
        let z0 = gz.div_euclid(step) * step;
        let tx = (gx - x0) as f32 / step as f32;
        let ty = (gy - y0) as f32 / step as f32;
        let tz = (gz - z0) as f32 / step as f32;

        let sample = |which: usize| -> f32 {
            let at = |dx: i32, dy: i32, dz: i32| {
                self.cave_field(
                    which,
                    (x0 + dx * step) as f64,
                    (y0 + dy * step) as f64,
                    (z0 + dz * step) as f64,
                )
            };
            let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
            let c00 = lerp(at(0, 0, 0), at(1, 0, 0), tx);
            let c10 = lerp(at(0, 1, 0), at(1, 1, 0), tx);
            let c01 = lerp(at(0, 0, 1), at(1, 0, 1), tx);
            let c11 = lerp(at(0, 1, 1), at(1, 1, 1), tx);
            let c0 = lerp(c00, c01, tz);
            let c1 = lerp(c10, c11, tz);
            lerp(c0, c1, ty)
        };

        let t1 = noise::SPAGHETTI_THRESHOLD as f32;
        let t2 = noise::SPAGHETTI2_THRESHOLD as f32;
        if sample(0) > noise::CAVE_THRESHOLD as f32 {
            return true;
        }
        if sample(1).abs() < t1 && sample(2).abs() < t1 {
            return true;
        }
        sample(3).abs() < t2 && sample(4).abs() < t2
    }

    fn carve_caves(
        &self,
        data: &mut [Block],
        columns: &[ColumnData],
        base_x: i32,
        base_y: i32,
        base_z: i32,
    ) {
        let step = noise::CAVE_GRID_STEP;
        let fstep = step as f64;

        // Sample 5 fields on the coarse 3D lattice
        let n = CAVE_DIM * CAVE_DIM * CAVE_DIM;
        let mut f_cave = vec![0.0f32; n];
        let mut f_s1a = vec![0.0f32; n];
        let mut f_s1b = vec![0.0f32; n];
        let mut f_s2a = vec![0.0f32; n];
        let mut f_s2b = vec![0.0f32; n];

        for gy in 0..CAVE_DIM {
            let fy = (base_y as f64) + gy as f64 * fstep;
            for gz in 0..CAVE_DIM {
                let fz = (base_z as f64) + gz as f64 * fstep;
                for gx in 0..CAVE_DIM {
                    let fx = (base_x as f64) + gx as f64 * fstep;
                    let i = (gy * CAVE_DIM + gz) * CAVE_DIM + gx;
                    f_cave[i] = self.cave_field(0, fx, fy, fz);
                    f_s1a[i] = self.cave_field(1, fx, fy, fz);
                    f_s1b[i] = self.cave_field(2, fx, fy, fz);
                    f_s2a[i] = self.cave_field(3, fx, fy, fz);
                    f_s2b[i] = self.cave_field(4, fx, fy, fz);
                }
            }
        }

        let t1 = noise::SPAGHETTI_THRESHOLD as f32;
        let t2 = noise::SPAGHETTI2_THRESHOLD as f32;
        let tc = noise::CAVE_THRESHOLD as f32;

        // Water shell: water is placed before caves are carved, so a cave
        // breaching an ocean/lake floor (or wall) would leave a dry air
        // pocket directly under water. Keep a solid shell of WATER_SHELL
        // blocks under the lowest underwater surface within 2 columns, so
        // caves never open into water. Uses the margin columns, so chunks
        // bordering an ocean agree with their neighbors.
        const WATER_SHELL: i32 = 4;
        let mut water_floor = vec![i32::MAX; CHUNK_SIZE * CHUNK_SIZE];
        for z in 0..CHUNK_SIZE as i32 {
            for x in 0..CHUNK_SIZE as i32 {
                let mut floor = i32::MAX;
                for dz in -2..=2 {
                    for dx in -2..=2 {
                        let c = &columns[col_idx(x + dx, z + dz)];
                        if c.surface_y < noise::SEA_LEVEL {
                            floor = floor.min(c.surface_y);
                        }
                    }
                }
                water_floor[z as usize * CHUNK_SIZE + x as usize] = floor;
            }
        }

        for y in 0..CHUNK_SIZE {
            let world_y = base_y + y as i32;
            if world_y < noise::CAVE_MIN_Y { continue; }

            for z in 0..CHUNK_SIZE {
                for x in 0..CHUNK_SIZE {
                    // Only carve solid terrain at or below the surface;
                    // everything above is already air / water.
                    let col = &columns[col_idx(x as i32, z as i32)];
                    if world_y > col.surface_y { continue; }

                    // Don't carve the protective shell under nearby water
                    let floor = water_floor[z * CHUNK_SIZE + x];
                    if floor != i32::MAX && world_y >= floor - WATER_SHELL { continue; }

                    let idx = block_idx(x, y, z);
                    match data[idx] {
                        Block::Air => continue,
                        Block::Solid(id)
                            if id == blocks::WATER || id == blocks::ICE || id == blocks::BEDROCK =>
                        {
                            continue
                        }
                        _ => {}
                    }

                    let cave = trilerp(&f_cave, x, y, z, step);
                    let carved = if cave > tc {
                        true
                    } else {
                        let s1a = trilerp(&f_s1a, x, y, z, step);
                        let s1b = trilerp(&f_s1b, x, y, z, step);
                        if s1a.abs() < t1 && s1b.abs() < t1 {
                            true
                        } else {
                            let s2a = trilerp(&f_s2a, x, y, z, step);
                            let s2b = trilerp(&f_s2b, x, y, z, step);
                            s2a.abs() < t2 && s2b.abs() < t2
                        }
                    };

                    if carved {
                        data[idx] = Block::Air;
                    }
                }
            }
        }
    }
}

impl TerrainGenerator {
    /// Place trees using integer hashing in GLOBAL coordinates, so neighboring
    /// chunks independently agree on every tree's position, height, and shape.
    /// A tree spawns where its hash is the strict maximum of its 3x3 neighborhood
    /// (guarantees >= 2 blocks spacing), a second hash passes the density gate,
    /// and the ground it roots on is NOT removed by the cave system.
    fn place_trees(&self, data: &mut [Block], columns: &[ColumnData], base_x: i32, base_y: i32, base_z: i32) {
    const SPACING_SEED: u32 = noise::SEED ^ 0xA341_316C;
    const DENSITY_SEED: u32 = noise::SEED ^ 0x9E37_79B9;
    const HEIGHT_SEED: u32 = noise::SEED ^ 0x3C6E_F372;

    for tz in -TREE_MARGIN..(CHUNK_SIZE as i32 + TREE_MARGIN) {
        for tx in -TREE_MARGIN..(CHUNK_SIZE as i32 + TREE_MARGIN) {
            let col = &columns[col_idx(tx, tz)];
            let density = col.biome.tree_density();
            if density <= 0.0 { continue; }
            if col.surface_y <= noise::SEA_LEVEL { continue; }

            let gx = base_x + tx;
            let gz = base_z + tz;

            // Density gate (cheap, do first)
            if hash01_2(gx, gz, DENSITY_SEED) >= density * 3.0 { continue; }

            // Local-maximum spacing check
            let r = hash2(gx, gz, SPACING_SEED);
            let mut is_max = true;
            'outer: for dz in -1..=1i32 {
                for dx in -1..=1i32 {
                    if dx == 0 && dz == 0 { continue; }
                    if hash2(gx + dx, gz + dz, SPACING_SEED) >= r {
                        is_max = false;
                        break 'outer;
                    }
                }
            }
            if !is_max { continue; }

            let surface_y = col.surface_y;

            // No floating trees: skip if the cave system carves away the
            // surface block (or the one below it) that this tree roots on.
            // Deterministic in world space, so neighboring chunks agree.
            if self.is_carved(gx, surface_y, gz) || self.is_carved(gx, surface_y - 1, gz) {
                continue;
            }

            let (log_id, leaves_id) = col.biome.tree_type();
            let h_rand = hash2(gx, gz, HEIGHT_SEED);
            let tree_height = if log_id == blocks::SPRUCE_LOG {
                5 + (h_rand % 3) as i32
            } else {
                4 + (h_rand % 3) as i32
            };

            // Trunk (only blocks inside this chunk)
            if (0..CHUNK_SIZE as i32).contains(&tx) && (0..CHUNK_SIZE as i32).contains(&tz) {
                for dy in 1..=tree_height {
                    let local_y = surface_y + dy - base_y;
                    if !(0..CHUNK_SIZE as i32).contains(&local_y) { continue; }
                    let idx = block_idx(tx as usize, local_y as usize, tz as usize);
                    if data[idx] == Block::Air {
                        data[idx] = Block::Solid(log_id);
                    }
                }
            }

            // Leaves
            let mut set_leaf = |lx: i32, ly: i32, lz: i32| {
                if !(0..CHUNK_SIZE as i32).contains(&lx) { return; }
                if !(0..CHUNK_SIZE as i32).contains(&ly) { return; }
                if !(0..CHUNK_SIZE as i32).contains(&lz) { return; }
                let idx = block_idx(lx as usize, ly as usize, lz as usize);
                if data[idx] == Block::Air {
                    data[idx] = Block::Solid(leaves_id);
                }
            };

            if log_id == blocks::SPRUCE_LOG {
                // Spruce: cone shape
                for dy in 2..=(tree_height + 1) {
                    let local_y = surface_y + dy - base_y;
                    let radius: i32 = if dy == tree_height + 1 { 0 }
                        else if dy >= tree_height - 1 { 1 }
                        else { 2 };
                    for dz in -radius..=radius {
                        for dx in -radius..=radius {
                            if dx.abs() == radius && dz.abs() == radius && radius > 0 { continue; }
                            set_leaf(tx + dx, local_y, tz + dz);
                        }
                    }
                }
            } else {
                // Oak / Birch: blob shape
                let leaves_start = tree_height - 2;
                for dy in leaves_start..=(tree_height + 1) {
                    let local_y = surface_y + dy - base_y;
                    let radius: i32 = if dy == tree_height + 1 || dy == leaves_start { 1 } else { 2 };
                    for dz in -radius..=radius {
                        for dx in -radius..=radius {
                            if (dy == tree_height + 1 || dy == leaves_start) && dx.abs() + dz.abs() > 1 { continue; }
                            if dx.abs() == 2 && dz.abs() == 2 { continue; }
                            set_leaf(tx + dx, local_y, tz + dz);
                        }
                    }
                }
            }
        }
    }
    }
}

struct ClimateGrid {
    temp: [f64; CLIMATE_DIM * CLIMATE_DIM],
    humid: [f64; CLIMATE_DIM * CLIMATE_DIM],
    cont: [f64; CLIMATE_DIM * CLIMATE_DIM],
    height_mod: [f64; CLIMATE_DIM * CLIMATE_DIM],
}

impl ClimateGrid {
    /// Bilinearly interpolate all four values at local block coords.
    fn sample(&self, lx: i32, lz: i32) -> (f64, f64, f64, f64) {
        let step = noise::CLIMATE_GRID_STEP as f64;
        let gx = (lx - CLIMATE_ORIGIN) as f64 / step;
        let gz = (lz - CLIMATE_ORIGIN) as f64 / step;
        let x0 = gx as usize;
        let z0 = gz as usize;
        let x1 = (x0 + 1).min(CLIMATE_DIM - 1);
        let z1 = (z0 + 1).min(CLIMATE_DIM - 1);
        let tx = gx - x0 as f64;
        let tz = gz - z0 as f64;

        let i00 = z0 * CLIMATE_DIM + x0;
        let i10 = z0 * CLIMATE_DIM + x1;
        let i01 = z1 * CLIMATE_DIM + x0;
        let i11 = z1 * CLIMATE_DIM + x1;

        let bilerp = |f: &[f64]| -> f64 {
            let a = f[i00] + (f[i10] - f[i00]) * tx;
            let b = f[i01] + (f[i11] - f[i01]) * tx;
            a + (b - a) * tz
        };

        (
            bilerp(&self.temp),
            bilerp(&self.humid),
            bilerp(&self.cont),
            bilerp(&self.height_mod),
        )
    }
}

#[inline(always)]
fn block_idx(x: usize, y: usize, z: usize) -> usize {
    (y * CHUNK_SIZE * CHUNK_SIZE) + (z * CHUNK_SIZE) + x
}

#[inline(always)]
fn col_idx(lx: i32, lz: i32) -> usize {
    ((lz + TREE_MARGIN) as usize) * COL_DIM + (lx + TREE_MARGIN) as usize
}

/// 2D fractal Brownian motion
fn fbm2(noise: &Perlin, x: f64, z: f64, base_scale: f64, octaves: usize, persistence: f64) -> f64 {
    let mut total = 0.0;
    let mut amplitude = 1.0;
    let mut frequency = base_scale;
    let mut max_amplitude = 0.0;
    for _ in 0..octaves {
        total += noise.get([x * frequency, z * frequency]) * amplitude;
        max_amplitude += amplitude;
        amplitude *= persistence;
        frequency *= 2.0;
    }
    total / max_amplitude
}

/// Trilinear interpolation of a coarse lattice field at block coords.
#[inline]
fn trilerp(field: &[f32], x: usize, y: usize, z: usize, step: usize) -> f32 {
    let x0 = x / step;
    let y0 = y / step;
    let z0 = z / step;
    let tx = (x - x0 * step) as f32 / step as f32;
    let ty = (y - y0 * step) as f32 / step as f32;
    let tz = (z - z0 * step) as f32 / step as f32;
    let x1 = x0 + 1;
    let y1 = y0 + 1;
    let z1 = z0 + 1;

    let at = |gx: usize, gy: usize, gz: usize| field[(gy * CAVE_DIM + gz) * CAVE_DIM + gx];

    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;

    let c00 = lerp(at(x0, y0, z0), at(x1, y0, z0), tx);
    let c10 = lerp(at(x0, y1, z0), at(x1, y1, z0), tx);
    let c01 = lerp(at(x0, y0, z1), at(x1, y0, z1), tx);
    let c11 = lerp(at(x0, y1, z1), at(x1, y1, z1), tx);

    let c0 = lerp(c00, c01, tz);
    let c1 = lerp(c10, c11, tz);
    lerp(c0, c1, ty)
}

/// Fast deterministic hash -> [0, 1)
#[inline]
fn hash01_2(x: i32, z: i32, seed: u32) -> f64 {
    (hash2(x, z, seed) as f64) / (u32::MAX as f64)
}

#[inline]
fn hash01_3(x: i32, y: i32, z: i32, seed: u32) -> f64 {
    (hash2(x, z.wrapping_mul(31).wrapping_add(y.wrapping_mul(0x9E37)), seed) as f64)
        / (u32::MAX as f64)
}

#[inline]
fn hash2(x: i32, z: i32, seed: u32) -> u32 {
    let mut h = (x as u32)
        .wrapping_mul(0x85EB_CA6B)
        ^ (z as u32).wrapping_mul(0xC2B2_AE35)
        ^ seed.wrapping_mul(0x27D4_EB2F);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    h
}
