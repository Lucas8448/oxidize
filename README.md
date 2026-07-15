# Oxidize

Oxidize is a real-time voxel rendering and terrain-performance study written in Rust with OpenGL/GLFW. It is a custom engine prototype, not a game-engine wrapper: chunk streaming, terrain generation, meshing, culling, and rendering are built directly in the repo.

## Current status

- Infinite horizontal chunk streaming around a first-person fly camera
- 32^3 voxel chunks with worker-thread terrain generation and Rayon mesh rebuilds
- Procedural terrain with biomes, oceans, caves, trees, water, ice, and block-specific textures
- Padded chunk snapshots for neighbor-aware face culling and ambient occlusion
- Opaque and transparent render passes with frustum culling, distance sorting, fog, and an FPS title-bar counter

## Controls

| Input | Action |
| --- | --- |
| Mouse | Look |
| W/A/S/D | Move |
| Space / Left Ctrl | Move up / down |
| Left Shift | Sprint |
| Esc | Quit |

## Run

```sh
cargo run --release
```

## Next work

See [ROADMAP.md](ROADMAP.md) for the path from renderer prototype to playable voxel sandbox.
