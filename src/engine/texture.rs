use gl::types::*;
use std::path::Path;

/// OpenGL texture wrapper
pub struct Texture {
    pub id: u32,
    pub width: u32,
    pub height: u32,
}

impl Texture {
    /// Load a texture from file
    #[allow(dead_code)]
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, String> {
        let img = image::open(path)
            .map_err(|e| format!("Failed to load texture: {}", e))?
            .flipv() // OpenGL expects bottom-left origin
            .to_rgba8();

        let (width, height) = img.dimensions();
        let data = img.into_raw();

        Self::from_rgba(&data, width, height)
    }

    /// Create a texture from raw RGBA data
    pub fn from_rgba(data: &[u8], width: u32, height: u32) -> Result<Self, String> {
        let mut id: u32 = 0;

        unsafe {
            gl::GenTextures(1, &mut id);
            gl::BindTexture(gl::TEXTURE_2D, id);

            gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::REPEAT as i32);
            gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::REPEAT as i32);
            gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST_MIPMAP_LINEAR as i32);
            gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as i32);
            // Limit mip depth: deep mip levels average across atlas tiles
            // and cause color bleeding between adjacent block textures.
            gl::TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAX_LEVEL, 4);

            gl::TexImage2D(
                gl::TEXTURE_2D,
                0,
                gl::RGBA as i32,
                width as i32,
                height as i32,
                0,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                data.as_ptr() as *const _,
            );

            gl::GenerateMipmap(gl::TEXTURE_2D);
        }

        Ok(Self { id, width, height })
    }

    /// Bind this texture to a texture unit
    pub unsafe fn bind(&self, unit: u32) {
        gl::ActiveTexture(gl::TEXTURE0 + unit);
        gl::BindTexture(gl::TEXTURE_2D, self.id);
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        unsafe {
            gl::DeleteTextures(1, &self.id);
        }
    }
}

// ---------------------------------------------------------------------------
// Procedural block atlas
//
// Every tile is built from TILEABLE multi-octave value noise instead of
// per-pixel white noise, which is what makes the materials read as grass,
// stone, bark, etc. instead of static. 32x32 px tiles in a 16x16 grid.
// Note: py = 0 is rendered at the TOP of a block face.
// ---------------------------------------------------------------------------

const TILE_SIZE: u32 = 32;
const ATLAS_TILES: u32 = 16;
const ATLAS_SIZE: u32 = TILE_SIZE * ATLAS_TILES;

type Rgb = (f32, f32, f32);

#[inline]
fn hash(x: u32, y: u32, seed: u32) -> u32 {
    let mut h = x
        .wrapping_mul(0x85EB_CA6B)
        ^ y.wrapping_mul(0xC2B2_AE35)
        ^ seed.wrapping_mul(0x27D4_EB2F);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    h
}

#[inline]
fn rand01(x: u32, y: u32, seed: u32) -> f32 {
    (hash(x, y, seed) >> 8) as f32 / 16_777_216.0
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// Tileable value noise: random lattice of `cells` x `cells` points
/// (cells must divide TILE_SIZE), smoothly interpolated, wrapping at the
/// tile edge so the texture tiles seamlessly across block faces.
fn vnoise(px: u32, py: u32, cells: u32, seed: u32) -> f32 {
    let cell = TILE_SIZE / cells;
    let cx = px / cell;
    let cy = py / cell;
    let fx = (px % cell) as f32 / cell as f32;
    let fy = (py % cell) as f32 / cell as f32;
    let sx = smooth(fx);
    let sy = smooth(fy);
    let x1 = (cx + 1) % cells;
    let y1 = (cy + 1) % cells;
    let r = |a: u32, b: u32| rand01(a, b, seed);
    lerp(
        lerp(r(cx, cy), r(x1, cy), sx),
        lerp(r(cx, y1), r(x1, y1), sx),
        sy,
    )
}

/// Tileable fractal noise (octaves double the lattice density).
fn fbm(px: u32, py: u32, base_cells: u32, octaves: u32, seed: u32) -> f32 {
    let mut total = 0.0;
    let mut amp = 1.0;
    let mut max = 0.0;
    let mut cells = base_cells;
    for i in 0..octaves {
        total += vnoise(px, py, cells.min(TILE_SIZE), seed.wrapping_add(i * 131)) * amp;
        max += amp;
        amp *= 0.5;
        cells *= 2;
    }
    total / max
}

#[inline]
fn mixc(a: Rgb, b: Rgb, t: f32) -> Rgb {
    (lerp(a.0, b.0, t), lerp(a.1, b.1, t), lerp(a.2, b.2, t))
}

#[inline]
fn scale(c: Rgb, s: f32) -> Rgb {
    (c.0 * s, c.1 * s, c.2 * s)
}

#[inline]
fn out(c: Rgb, a: u8) -> (u8, u8, u8, u8) {
    (
        c.0.clamp(0.0, 255.0) as u8,
        c.1.clamp(0.0, 255.0) as u8,
        c.2.clamp(0.0, 255.0) as u8,
        a,
    )
}

fn fill_tile<F: Fn(u32, u32) -> (u8, u8, u8, u8)>(data: &mut [u8], tile: u32, f: F) {
    let tx = tile % ATLAS_TILES;
    let ty = tile / ATLAS_TILES;
    for py in 0..TILE_SIZE {
        for px in 0..TILE_SIZE {
            let (r, g, b, a) = f(px, py);
            let x = tx * TILE_SIZE + px;
            let y = ty * TILE_SIZE + py;
            let idx = ((y * ATLAS_SIZE + x) * 4) as usize;
            data[idx] = r;
            data[idx + 1] = g;
            data[idx + 2] = b;
            data[idx + 3] = a;
        }
    }
}

/// Dirt material, shared by the dirt tile and the lower part of grass side.
fn dirt_px(px: u32, py: u32, s: u32) -> Rgb {
    let n = fbm(px, py, 8, 3, s);
    let mut c = mixc((96.0, 66.0, 46.0), (138.0, 100.0, 68.0), n);
    // Small embedded pebbles
    if vnoise(px, py, 16, s + 31) > 0.84 {
        let shade = 0.8 + 0.4 * rand01(px, py, s + 32);
        c = scale((115.0, 102.0, 92.0), shade);
    }
    c
}

/// Bark material: vertical ridges + grooves, used by oak and spruce logs.
fn bark_px(px: u32, py: u32, dark: Rgb, light: Rgb, s: u32) -> Rgb {
    // Ridge profile is a function of px only -> vertical streaks
    let ridge = vnoise(px, 0, 16, s);
    let grain = fbm(px, py, 8, 2, s + 7);
    let mut c = mixc(dark, light, 0.45 * ridge + 0.55 * grain);
    if ridge < 0.3 {
        c = scale(c, 0.68); // deep groove
    } else if ridge > 0.8 {
        c = scale(c, 1.12); // ridge highlight
    }
    c
}

pub fn generate_block_atlas() -> Texture {
    let mut data = vec![0u8; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize];

    // 0: Grass top - mottled two-tone green with bright blade specks
    fill_tile(&mut data, block_textures::GRASS_TOP, |px, py| {
        let n = fbm(px, py, 8, 3, 100);
        let mut c = mixc((58.0, 96.0, 38.0), (98.0, 148.0, 60.0), n);
        if fbm(px, py, 4, 2, 105) < 0.32 {
            c = scale(c, 0.88); // darker patches
        }
        if rand01(px, py, 109) > 0.96 {
            c = scale(c, 1.25); // grass blade highlights
        }
        out(c, 255)
    });

    // 1: Grass side - jagged grass rim over dirt with a shadow line
    fill_tile(&mut data, block_textures::GRASS_SIDE, |px, py| {
        let edge = 6 + (vnoise(px, 0, 8, 200) * 6.0) as u32; // 6..12 px rim
        if py < edge {
            let n = fbm(px, py, 8, 3, 201);
            let mut c = mixc((48.0, 82.0, 34.0), (84.0, 128.0, 52.0), n);
            if rand01(px, py, 202) > 0.96 {
                c = scale(c, 1.2);
            }
            out(c, 255)
        } else if py < edge + 2 {
            out(scale(dirt_px(px, py, 300), 0.7), 255) // shadow under rim
        } else {
            out(dirt_px(px, py, 300), 255)
        }
    });

    // 2: Dirt
    fill_tile(&mut data, block_textures::DIRT, |px, py| out(dirt_px(px, py, 300), 255));

    // 3: Stone - gray fbm with dark veins and rare mineral glints
    fill_tile(&mut data, block_textures::STONE, |px, py| {
        let n = fbm(px, py, 8, 3, 400);
        let mut c = mixc((102.0, 102.0, 104.0), (142.0, 140.0, 137.0), n);
        let vein = fbm(px, py, 4, 2, 407);
        if (vein - 0.5).abs() < 0.035 {
            c = scale(c, 0.72);
        }
        if rand01(px, py, 409) > 0.985 {
            c = scale(c, 1.18);
        }
        out(c, 255)
    });

    // 4: Bedrock - harsh dark/light patchwork
    fill_tile(&mut data, block_textures::BEDROCK, |px, py| {
        let n = fbm(px, py, 8, 3, 500);
        let c = if n < 0.45 {
            mixc((28.0, 28.0, 32.0), (45.0, 45.0, 50.0), n / 0.45)
        } else {
            mixc((60.0, 60.0, 66.0), (95.0, 92.0, 98.0), (n - 0.45) / 0.55)
        };
        out(c, 255)
    });

    // 5: Water - soft horizontal waves, low noise
    fill_tile(&mut data, block_textures::WATER, |px, py| {
        let n = fbm(px, py, 4, 2, 600);
        let wave = ((py as f32 * 0.35 + n * 6.0).sin()) * 0.5 + 0.5;
        let mut c = mixc((24.0, 76.0, 150.0), (66.0, 136.0, 205.0), 0.35 * wave + 0.65 * n);
        if wave > 0.85 {
            c = scale(c, 1.15); // crest highlight
        }
        let _ = px;
        out(c, 170)
    });

    // 6: Sand - fine grain with subtle ripple bands
    fill_tile(&mut data, block_textures::SAND, |px, py| {
        let n = fbm(px, py, 16, 2, 700);
        let ripple = ((py as f32 * 0.5 + fbm(px, py, 4, 1, 702) * 5.0).sin()) * 0.5 + 0.5;
        let mut c = mixc((198.0, 176.0, 128.0), (232.0, 212.0, 162.0), 0.6 * n + 0.4 * ripple);
        if rand01(px, py, 703) > 0.97 {
            c = scale(c, 0.85); // dark grains
        }
        out(c, 255)
    });

    // 7: Gravel - pebble blotches with dark gaps
    fill_tile(&mut data, block_textures::GRAVEL, |px, py| {
        let v = vnoise(px, py, 8, 800);
        let mut c = mixc((88.0, 84.0, 80.0), (150.0, 144.0, 138.0), v);
        if fbm(px, py, 16, 1, 801) < 0.25 {
            c = scale(c, 0.68); // gaps between pebbles
        }
        out(c, 255)
    });

    // 8: Snow - soft bright drifts with sparkle
    fill_tile(&mut data, block_textures::SNOW, |px, py| {
        let n = fbm(px, py, 8, 2, 900);
        let mut c = mixc((232.0, 236.0, 244.0), (252.0, 253.0, 255.0), n);
        if fbm(px, py, 4, 1, 902) < 0.25 {
            c = scale(c, 0.94);
        }
        if rand01(px, py, 903) > 0.985 {
            c = (255.0, 255.0, 255.0);
        }
        out(c, 255)
    });

    // 9: Sandstone - horizontal strata
    fill_tile(&mut data, block_textures::SANDSTONE, |px, py| {
        let band = ((py as f32 * 0.45 + fbm(px, py, 4, 2, 1000) * 3.0).sin()) * 0.5 + 0.5;
        let grain = 0.92 + 0.16 * fbm(px, py, 16, 1, 1003);
        let c = scale(mixc((192.0, 168.0, 118.0), (222.0, 202.0, 152.0), band), grain);
        out(c, 255)
    });

    // 10: Mud - dark wet blotches with damp sheen
    fill_tile(&mut data, block_textures::MUD, |px, py| {
        let n = fbm(px, py, 8, 3, 1100);
        let mut c = mixc((66.0, 48.0, 34.0), (104.0, 78.0, 56.0), n);
        if vnoise(px, py, 4, 1104) > 0.7 {
            c = scale(c, 1.18); // wet sheen
        }
        out(c, 255)
    });

    // 11: Dry grass (savanna) - clumpy yellow-brown
    fill_tile(&mut data, block_textures::DRY_GRASS, |px, py| {
        let n = fbm(px, py, 8, 3, 1200);
        let mut c = mixc((148.0, 124.0, 58.0), (192.0, 166.0, 86.0), n);
        if fbm(px, py, 4, 2, 1202) < 0.3 {
            c = mixc(c, (120.0, 96.0, 48.0), 0.5); // parched patches
        }
        if rand01(px, py, 1203) > 0.96 {
            c = scale(c, 1.2);
        }
        out(c, 255)
    });

    // 12: Podzol - brown forest floor with orange patches
    fill_tile(&mut data, block_textures::PODZOL, |px, py| {
        let n = fbm(px, py, 8, 3, 1300);
        let mut c = mixc((86.0, 58.0, 34.0), (128.0, 90.0, 52.0), n);
        if vnoise(px, py, 4, 1302) > 0.68 {
            c = mixc(c, (150.0, 96.0, 44.0), 0.5);
        }
        out(c, 255)
    });

    // 13: Ice - pale blue with bright fracture streaks
    fill_tile(&mut data, block_textures::ICE, |px, py| {
        let n = fbm(px, py, 8, 2, 1400);
        let mut c = mixc((168.0, 206.0, 234.0), (214.0, 238.0, 250.0), n);
        let crack = fbm(px, py, 4, 2, 1403);
        if (crack - 0.5).abs() < 0.04 {
            c = (240.0, 250.0, 255.0);
        }
        out(c, 215)
    });

    // 14: Clay - smooth low-contrast gray-blue
    fill_tile(&mut data, block_textures::CLAY, |px, py| {
        let n = fbm(px, py, 8, 2, 1500);
        out(mixc((138.0, 142.0, 152.0), (166.0, 170.0, 180.0), n), 255)
    });

    // 15: Oak log - ridged brown bark
    fill_tile(&mut data, block_textures::LOG, |px, py| {
        out(bark_px(px, py, (78.0, 56.0, 38.0), (116.0, 86.0, 58.0), 1600), 255)
    });

    // 16: Oak leaves - clustered foliage with clustered gaps
    fill_tile(&mut data, block_textures::LEAVES, |px, py| {
        let cluster = fbm(px, py, 8, 3, 1700);
        if cluster < 0.24 {
            return (0, 0, 0, 0); // gap in foliage
        }
        let n = fbm(px, py, 8, 3, 1701);
        let mut c = mixc((30.0, 72.0, 22.0), (66.0, 124.0, 38.0), n);
        if cluster < 0.32 {
            c = scale(c, 0.8); // darker rim around gaps
        }
        if rand01(px, py, 1702) > 0.97 {
            c = scale(c, 1.25); // leaf highlights
        }
        out(c, 255)
    });

    // 17: Birch log - pale bark with dark lenticel bars
    fill_tile(&mut data, block_textures::BIRCH_LOG, |px, py| {
        let n = fbm(px, py, 8, 2, 1800);
        let mut c = mixc((222.0, 220.0, 210.0), (240.0, 238.0, 230.0), n);
        if vnoise(px, 0, 16, 1802) < 0.25 {
            c = scale(c, 0.92); // faint vertical streaks
        }
        // Short horizontal dark bars, placed per 7x5 cell
        if rand01(px / 7, py / 5, 1801) < 0.18 && py % 5 < 2 && px % 7 < 4 {
            c = (52.0, 48.0, 44.0);
        }
        out(c, 255)
    });

    // 18: Spruce log - dark ridged bark
    fill_tile(&mut data, block_textures::SPRUCE_LOG, |px, py| {
        out(bark_px(px, py, (52.0, 36.0, 24.0), (82.0, 60.0, 40.0), 1900), 255)
    });

    // 19: Spruce leaves - dense dark needles, fewer gaps
    fill_tile(&mut data, block_textures::SPRUCE_LEAVES, |px, py| {
        let cluster = fbm(px, py, 8, 3, 2000);
        if cluster < 0.18 {
            return (0, 0, 0, 0);
        }
        let n = fbm(px, py, 8, 3, 2001);
        let mut c = mixc((18.0, 52.0, 28.0), (44.0, 92.0, 50.0), n);
        if rand01(px, py, 2002) > 0.97 {
            c = scale(c, 1.2);
        }
        out(c, 255)
    });

    // 20: Missing texture - magenta/black checker
    fill_tile(&mut data, block_textures::MISSING, |px, py| {
        if ((px / 8) + (py / 8)) % 2 == 0 {
            (255, 0, 255, 255)
        } else {
            (0, 0, 0, 255)
        }
    });

    Texture::from_rgba(&data, ATLAS_SIZE, ATLAS_SIZE).expect("Failed to create block atlas")
}

/// UV coordinates for a tile in the atlas, inset by half a texel on every
/// side so neighboring tiles never bleed through filtering.
/// Returns (u_min, v_min, u_max, v_max)
pub fn get_tile_uvs(tile_index: u32) -> (f32, f32, f32, f32) {
    const TILE_UV_SIZE: f32 = 1.0 / ATLAS_TILES as f32;
    const INSET: f32 = 0.5 / ATLAS_SIZE as f32;

    let tile_x = tile_index % ATLAS_TILES;
    let tile_y = tile_index / ATLAS_TILES;

    let u_min = tile_x as f32 * TILE_UV_SIZE;
    let v_min = tile_y as f32 * TILE_UV_SIZE;
    let u_max = u_min + TILE_UV_SIZE;
    let v_max = v_min + TILE_UV_SIZE;

    (u_min + INSET, v_min + INSET, u_max - INSET, v_max - INSET)
}

/// Block texture indices in the atlas
pub mod block_textures {
    pub const GRASS_TOP: u32 = 0;
    pub const GRASS_SIDE: u32 = 1;
    pub const DIRT: u32 = 2;
    pub const STONE: u32 = 3;
    pub const BEDROCK: u32 = 4;
    pub const WATER: u32 = 5;
    pub const SAND: u32 = 6;
    pub const GRAVEL: u32 = 7;
    pub const SNOW: u32 = 8;
    pub const SANDSTONE: u32 = 9;
    pub const MUD: u32 = 10;
    pub const DRY_GRASS: u32 = 11;
    pub const PODZOL: u32 = 12;
    pub const ICE: u32 = 13;
    pub const CLAY: u32 = 14;
    pub const LOG: u32 = 15;
    pub const LEAVES: u32 = 16;
    pub const BIRCH_LOG: u32 = 17;
    pub const SPRUCE_LOG: u32 = 18;
    pub const SPRUCE_LEAVES: u32 = 19;
    pub const MISSING: u32 = 20;  // row 1, col 4
}
