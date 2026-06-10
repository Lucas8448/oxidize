/// Default window dimensions
pub const DEFAULT_WINDOW_WIDTH: u32 = 1600;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 1200;

/// Sky color (RGBA) - matched to the shader fog color for a seamless horizon
pub const CLEAR_COLOR: (f32, f32, f32, f32) = (0.62, 0.76, 0.95, 1.0);

/// Camera configuration
pub const CAMERA_FOV_Y_DEGREES: f32 = 60.0;
pub const CAMERA_Z_NEAR: f32 = 0.1;
pub const CAMERA_Z_FAR: f32 = 900.0;
pub const CAMERA_MOVE_SPEED: f32 = 12.0;
pub const CAMERA_SPRINT_MULTIPLIER: f32 = 3.0;
pub const CAMERA_MOUSE_SENSITIVITY: f32 = 0.0025;

/// Chunk loading settings.
/// Chunks are 32^3, so distances are in 32-block units.
/// Render distance 10 => 320 blocks of visible terrain in every direction.
pub const DEFAULT_RENDER_DISTANCE: i32 = 10;

/// Vertical world size in chunks (world spans y = 0..WORLD_CHUNKS_Y*32)
pub const WORLD_CHUNKS_Y: i32 = 5;

/// Per-frame budgets (chunks are 64x larger than the old 8^3 layout,
/// so budgets are much smaller while throughput is much higher)
pub const MAX_NEW_CHUNKS_PER_FRAME: usize = 96;
pub const MAX_MESH_REBUILDS_PER_FRAME: usize = 16;
pub const MAX_CHUNK_RECEIVES_PER_FRAME: usize = 24;

/// Fog configuration, derived from render distance at runtime.
/// Fog ends slightly inside the loaded region to hide chunk pop-in.
pub fn fog_range(render_distance: i32, chunk_size: usize) -> (f32, f32) {
    let end = (render_distance * chunk_size as i32 - 16) as f32;
    (end * 0.55, end)
}

/// Terrain generation noise parameters (Minecraft-style)
pub mod noise {
    pub const SEED: u32 = 12345;

    // World height settings (world is 0..160 blocks tall)
    pub const SEA_LEVEL: i32 = 40;
    pub const BASE_HEIGHT: i32 = 58;   // Average terrain height

    // Main terrain noise - balanced hills
    pub const TERRAIN_SCALE: f64 = 0.0035;
    pub const TERRAIN_OCTAVES: usize = 5;
    pub const TERRAIN_PERSISTENCE: f64 = 0.5;
    pub const TERRAIN_HEIGHT: f64 = 64.0;   // Height variation amplitude

    // Detail noise (smaller bumps)
    pub const DETAIL_SCALE: f64 = 0.03;
    pub const DETAIL_HEIGHT: f64 = 4.0;

    // Ocean shaping: where continentalness drops below OCEAN_CONT_THRESHOLD
    // the terrain is depressed by up to OCEAN_DEPTH blocks, guaranteeing
    // that ocean biomes actually sit below sea level and fill with water.
    pub const OCEAN_CONT_THRESHOLD: f64 = -0.1;
    pub const OCEAN_DEPTH: f64 = 30.0;

    // 3D cave noise (swiss cheese - big caverns, less common)
    pub const CAVE_SCALE: f64 = 0.025;
    pub const CAVE_THRESHOLD: f64 = 0.65;
    pub const CAVE_MIN_Y: i32 = 2;

    // Spaghetti cave noise (winding tunnels - main cave system)
    pub const SPAGHETTI_SCALE: f64 = 0.03;
    pub const SPAGHETTI_THRESHOLD: f64 = 0.055;

    // Second spaghetti layer for more connectivity
    pub const SPAGHETTI2_SCALE: f64 = 0.02;
    pub const SPAGHETTI2_THRESHOLD: f64 = 0.05;

    // Spacing (in blocks) of the coarse lattices that noise is sampled on.
    // Values between lattice points are interpolated (bi/tri-linearly),
    // cutting noise calls by ~16x (climate) and ~64x (caves).
    pub const CLIMATE_GRID_STEP: usize = 4;
    pub const CAVE_GRID_STEP: usize = 4;

    // Block layer depths
    pub const DIRT_DEPTH: i32 = 4;
    pub const BEDROCK_LAYERS: i32 = 3;

    // Biome noise parameters - multiple scales for varied biome shapes
    // Primary (large scale) - determines overall biome regions
    pub const TEMPERATURE_SCALE: f64 = 0.0015;
    pub const HUMIDITY_SCALE: f64 = 0.002;
    pub const CONTINENTALNESS_SCALE: f64 = 0.0008;

    // Secondary (medium scale) - adds variation to biome edges
    pub const TEMPERATURE_SCALE_2: f64 = 0.006;
    pub const HUMIDITY_SCALE_2: f64 = 0.008;
    pub const CONTINENTALNESS_SCALE_2: f64 = 0.004;

    // Tertiary (small scale) - fine detail and irregular edges
    pub const TEMPERATURE_SCALE_3: f64 = 0.02;
    pub const HUMIDITY_SCALE_3: f64 = 0.025;
    pub const CONTINENTALNESS_SCALE_3: f64 = 0.015;

    // Noise layer weights (should sum to ~1.0)
    pub const BIOME_WEIGHT_PRIMARY: f64 = 0.6;
    pub const BIOME_WEIGHT_SECONDARY: f64 = 0.28;
    pub const BIOME_WEIGHT_TERTIARY: f64 = 0.12;
}

/// Biome types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Biome {
    Ocean,
    Beach,
    Plains,
    Forest,
    Desert,
    Tundra,
    Swamp,
    Mountains,
    Savanna,
    Taiga,
}

impl Biome {
    /// Determine biome from temperature, humidity, and continentalness values
    /// All values are in range -1.0 to 1.0
    pub fn from_climate(temperature: f64, humidity: f64, continentalness: f64, height: i32, sea_level: i32) -> Self {
        // Ocean check - low continentalness or below sea level
        if continentalness < -0.2 || height < sea_level - 3 {
            return Biome::Ocean;
        }

        // Beach - near sea level with moderate continentalness
        if height >= sea_level - 2 && height <= sea_level + 2 && continentalness < 0.1 {
            return Biome::Beach;
        }

        // Mountains - high continentalness (represents elevation tendency)
        if continentalness > 0.6 {
            if temperature < -0.3 {
                return Biome::Tundra;
            }
            return Biome::Mountains;
        }

        // Temperature-based biomes
        if temperature < -0.4 {
            // Cold biomes
            if humidity > 0.2 {
                return Biome::Taiga;
            }
            Biome::Tundra
        } else if temperature < 0.2 {
            // Temperate biomes
            if humidity > 0.3 {
                return Biome::Swamp;
            } else if humidity > -0.2 {
                return Biome::Forest;
            }
            Biome::Plains
        } else {
            // Hot biomes
            if humidity < -0.2 {
                return Biome::Desert;
            } else if humidity < 0.3 {
                return Biome::Savanna;
            }
            Biome::Swamp
        }
    }

    /// Get the surface block for this biome
    pub fn surface_block(&self) -> u8 {
        match self {
            Biome::Ocean => blocks::SAND,
            Biome::Beach => blocks::SAND,
            Biome::Plains => blocks::GRASS,
            Biome::Forest => blocks::GRASS,
            Biome::Desert => blocks::SAND,
            Biome::Tundra => blocks::SNOW,
            Biome::Swamp => blocks::MUD,
            Biome::Mountains => blocks::STONE,
            Biome::Savanna => blocks::DRY_GRASS,
            Biome::Taiga => blocks::PODZOL,
        }
    }

    /// Get the subsurface block for this biome (just below surface)
    pub fn subsurface_block(&self) -> u8 {
        match self {
            Biome::Ocean => blocks::SAND,
            Biome::Beach => blocks::SAND,
            Biome::Plains => blocks::DIRT,
            Biome::Forest => blocks::DIRT,
            Biome::Desert => blocks::SANDSTONE,
            Biome::Tundra => blocks::DIRT,
            Biome::Swamp => blocks::MUD,
            Biome::Mountains => blocks::STONE,
            Biome::Savanna => blocks::DIRT,
            Biome::Taiga => blocks::DIRT,
        }
    }

    /// Get terrain height modifier for this biome
    pub fn height_modifier(&self) -> f64 {
        match self {
            Biome::Ocean => -0.4,
            Biome::Beach => -0.1,
            Biome::Plains => 0.0,
            Biome::Forest => 0.1,
            Biome::Desert => 0.15,
            Biome::Tundra => 0.15,
            Biome::Swamp => -0.15,
            Biome::Mountains => 0.6,
            Biome::Savanna => 0.1,
            Biome::Taiga => 0.2,
        }
    }

    /// Get tree density for this biome (0.0 = no trees, 1.0 = maximum trees)
    pub fn tree_density(&self) -> f64 {
        match self {
            Biome::Ocean => 0.0,
            Biome::Beach => 0.0,
            Biome::Plains => 0.02,
            Biome::Forest => 0.15,
            Biome::Desert => 0.0,
            Biome::Tundra => 0.01,
            Biome::Swamp => 0.08,
            Biome::Mountains => 0.03,
            Biome::Savanna => 0.02,
            Biome::Taiga => 0.12,
        }
    }

    /// Get the type of tree for this biome (returns log_id, leaves_id)
    pub fn tree_type(&self) -> (u8, u8) {
        match self {
            Biome::Taiga | Biome::Tundra | Biome::Mountains => (blocks::SPRUCE_LOG, blocks::SPRUCE_LEAVES),
            Biome::Plains => (blocks::BIRCH_LOG, blocks::LEAVES), // Birch trees in plains
            _ => (blocks::LOG, blocks::LEAVES), // Oak trees elsewhere
        }
    }
}

/// Block type identifiers
#[allow(dead_code)]
pub mod blocks {
    pub const GRASS: u8 = 1;
    pub const DIRT: u8 = 2;
    pub const STONE: u8 = 3;
    pub const BEDROCK: u8 = 4;
    pub const WATER: u8 = 5;
    pub const SAND: u8 = 6;
    pub const GRAVEL: u8 = 7;
    pub const SNOW: u8 = 8;
    pub const SANDSTONE: u8 = 9;
    pub const MUD: u8 = 10;
    pub const DRY_GRASS: u8 = 11;
    pub const PODZOL: u8 = 12;
    pub const ICE: u8 = 13;
    pub const CLAY: u8 = 14;
    pub const LOG: u8 = 15;
    pub const LEAVES: u8 = 16;
    pub const BIRCH_LOG: u8 = 17;
    pub const SPRUCE_LOG: u8 = 18;
    pub const SPRUCE_LEAVES: u8 = 19;
}
