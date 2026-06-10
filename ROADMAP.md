# Oxidize Roadmap

Prioritized path from tech demo to playable game. Each phase is shippable on
its own; later phases assume the earlier ones.

## Phase 1 — Make it a game (player & interaction)

1. **Player physics**: AABB-vs-voxel collision, gravity, jumping, step-up,
   swimming in water. Keep the current fly-cam as a debug toggle (F-key).
   This needs a `get_block(world_pos)` lookup on `World` — cheap with the
   existing chunk HashMap.
2. **Block targeting & editing**: DDA voxel raycast from the camera,
   wireframe highlight on the targeted block, left-click break / right-click
   place. On edit: set block, mark chunk + affected neighbors dirty (the
   meshing pipeline already handles the rest).
3. **Edit persistence across unload**: store player edits as sparse
   per-chunk diffs (`HashMap<ChunkPos, HashMap<u16, Block>>`) applied on top
   of generated terrain, so regenerated chunks replay edits. This is the
   prerequisite for saving worlds.
4. **Crosshair + hotbar UI**: simple textured-quad overlay pass (orthographic,
   no depth). Number keys / scroll to pick a block type to place.

## Phase 2 — World persistence

5. **Save/load**: serialize edit diffs + player position + seed to disk
   (bincode or similar, one region file per N×N chunks). Generated terrain is
   deterministic from the seed, so only diffs need storing.
6. **Config**: seed, render distance, FOV, mouse sensitivity in a TOML file.

## Phase 3 — Light & atmosphere (biggest visual payoff)

7. **Voxel lighting**: BFS-propagated sunlight + block light (torches),
   stored per block, sampled per vertex and combined with the existing AO.
   This is what makes caves dark and torches matter — arguably the single
   biggest "feels like Minecraft" feature.
8. **Day/night cycle**: animate sun direction + sky/fog colors over time;
   stars at night. The shader already separates sun and ambient terms.
9. **Water polish**: animated UV scroll (time uniform), underwater fog tint,
   waving leaves (cheap vertex sway by world position).

## Phase 4 — Richer world generation

10. **Decorations**: tall grass, flowers, cacti, mushrooms as cross-quad
    meshes; boulders, surface gravel/clay patches.
11. **Ores**: coal/iron/gold/diamond veins via the existing hash + lattice
    machinery, depth-banded like Minecraft.
12. **Rivers**: ridged noise carving down to sea level, connecting to oceans.
13. **Terrain v2**: 3D density-based terrain (overhangs, floating islands in
    mountains) — the cave lattice infrastructure already does trilinear
    density interpolation, this generalizes it to the terrain surface itself.

## Phase 5 — Performance, next tier (when render distance grows)

14. **Texture array + greedy meshing**: switch the atlas to
    `GL_TEXTURE_2D_ARRAY` (kills UV-inset hacks and mip bleeding), then merge
    coplanar same-texture faces. 5-20x fewer triangles; AO must split merged
    quads, so do it after lighting settles.
15. **Buffer reuse**: pool VBOs instead of delete/recreate on every remesh;
    persistent-mapped staging buffer for uploads.
16. **Occlusion culling**: cave/room visibility (chunk connectivity graph,
    "advanced cave culling" algorithm) — huge win underground.
17. **Distant-chunk LOD**: half-resolution meshes beyond ~12 chunks.

## Phase 6 — Life

18. **Audio**: footsteps per block type, ambient wind/water, break/place
    sounds (`rodio` crate).
19. **Entities**: flesh out `entity.rs` — position/velocity/AABB component
    struct, then passive mobs with simple wander AI.
20. **Items**: dropped-block entities, simple inventory beyond the hotbar.

## Engine hygiene (ongoing)

- Debug overlay (F3-style: FPS, position, chunk counts, draw calls) once text
  rendering exists; until then the title bar works.
- Replace `expect`/`unwrap` in init paths with real error messages.
- Unit tests for terrain determinism (same seed + pos => same blocks) and
  mesh invariants (no out-of-bounds indices).
