# RustCraft iOS — Project Architecture Blueprint

RustCraft iOS is a modular, Minecraft-style voxel sandbox written in Rust on
**Bevy 0.15**, shipped to iPhone/iPad as an unsigned `RustCraft.ipa` built by
XcodeGen + `xcodebuild` in GitHub Actions. All gameplay logic is plain Rust
that is unit-tested on Linux; Bevy plugins are thin wrappers around it.

## Targets

| Target                    | How                                                        |
|---------------------------|------------------------------------------------------------|
| `aarch64-apple-ios`       | `cargo build --release --target aarch64-apple-ios --lib` → `librustcraft.a`, linked by the Xcode app (`ios/main.m` calls `main_rs`) |
| Desktop (dev only)        | `cargo run --bin rustcraft-desktop` (keyboard + mouse fallback) |
| Tests                     | `cargo test` (pure logic, no GPU or window needed)          |

## Directory layout

```
Cargo.toml            crate `rustcraft`: lib (staticlib + rlib) + desktop bin
project.yml           XcodeGen spec → RustCraft.xcodeproj (scheme `RustCraft`)
Info.plist            iOS bundle config (fullscreen, landscape, file sharing, LAN)
ios/main.m            Objective-C entry point → `main_rs()` from the static lib
.github/workflows/    build_ipa.yml: macOS runner builds the unsigned IPA
src/
  lib.rs              `run()` app builder, `RustCraftPlugin`, `#[bevy_main]`
  main.rs             desktop launcher
  world/
    block.rs          `BlockId` (u8) + properties (solid, transparent, color)
    chunk.rs          16×256×16 `Chunk`, `ChunkPos`, coordinate helpers
    generation.rs     seeded Perlin fBm terrain, beaches, water, trees
    meshing.rs        greedy mesher → `MeshData` (opaque + transparent passes)
    raycast.rs        voxel DDA ray cast for block picking
    daynight.rs       `DayNightCycle`: sun angle, light, sky colour
    mod.rs            `WorldPlugin`, `VoxelWorld` resource, chunk streaming
  player/
    physics.rs        AABB, axis-separated swept collision, gravity, jump
    touch.rs          multi-touch: left joystick, right look, jump/break/place
    mod.rs            `PlayerPlugin`, input merge (touch + keyboard), camera
  ui/
    inventory.rs      `Item`, `ItemStack` (max 64), 36-slot `Inventory` + hotbar
    crafting.rs       shaped `Recipe`s, grid matching, inventory crafting
    mod.rs            `UiPlugin`: hotbar, crosshair, touch buttons, craft panel
  net/
    protocol.rs       versioned binary `Packet` codec (magic `RCFT`)
    server.rs         transport-free host/client sessions (ids, relays, sync)
    mod.rs            `NetPlugin`: non-blocking UDP host/client, remote players
  skins/
    mod.rs            64×64 PNG skin loading/validation, UV map, player model
```

## Core design rules

1. **Logic/engine split.** Every algorithm (terrain, meshing, physics, touch
   gestures, inventory, crafting, packets, skins, day/night) lives in a pure
   module with no ECS access, so it is deterministic and unit-testable.
   Bevy systems only move data between ECS and those modules.
2. **No asset files.** Colours come from vertex colours, text uses Bevy's
   `default_font`, and the fallback skin is generated in code. Nothing has to
   be bundled into the `.app` besides the binary.
3. **Minimal Bevy features.** `default-features = false`; no audio (ALSA),
   no gamepad (udev), so the crate compiles on stock Linux CI and on iOS.
4. **World coordinates.** `IVec3` block coords; chunk = `div_euclid(16)` on
   x/z; y ∈ [0, 256). Block (x, y, z) occupies `[x, x+1) × [y, y+1) × [z, z+1)`.

## Subsystems

- **Terrain** — `TerrainGenerator::new(seed)`; height = base 64 + fBm Perlin
  (4 octaves). Bedrock y=0, stone, 3 dirt, grass top; sand at/below sea level
  (62) with water fill; deterministic hashed tree placement inside chunk
  interiors.
- **Greedy meshing** — per axis & face direction, build a 2-D mask of visible
  faces keyed by block, merge into maximal rectangles. Face visible when
  neighbour is transparent and not the same block. Chunk-border neighbours
  are supplied by a closure (`VoxelWorld::get_block`).
- **Physics** — player AABB 0.6×1.8×0.6, gravity 28 m/s², jump 8.5 m/s,
  movement resolved Y → X → Z against solid voxels; `on_ground` flag.
- **Touch controls** — left half: floating virtual joystick (radius 70 px);
  right half: drag to look, quick tap breaks, long press (≥0.45 s) places.
  Jump button above the bottom-right corner; touches starting on UI widgets
  (`BlocksTouch` nodes) are ignored. Buttons: View (1st/3rd person), Craft,
  Host, Join.
  Desktop: WASD/Space, mouse look, LMB break, RMB place, 1–9 hotbar.
- **Inventory/crafting** — 36 slots, slots 0–8 are the hotbar, stack max 64.
  Recipes are shaped patterns (trimmed before matching) and expose ingredient
  totals so the touch craft panel can craft straight from the inventory.
- **Day/night** — `time ∈ [0,1)` (0 = sunrise), default 10 min/day; drives
  `DirectionalLight` rotation/illuminance, `AmbientLight` and `ClearColor`.
- **Skins** — standard 64×64 Minecraft-layout PNG. On launch loads
  `$HOME/Documents/skin.png` (put it there with the iOS Files app; enabled by
  `UIFileSharingEnabled`), else a generated default. Invalid sizes are
  rejected with `SkinError`. Skins are synced to other players (raw RGBA in
  one `Skin` packet) and visible on yourself in third-person view.
- **Multiplayer** — UDP, port 25570. Host button starts a server; Join
  broadcasts `Hello` on the LAN or uses `$HOME/Documents/server.txt`
  (`ip:port`). Packets: Hello, Welcome, PlayerState (20 Hz), BlockChange,
  Skin, Leave, KeepAlive. Host relays states and block edits to all peers,
  replays the block log to late joiners and trusts ids by address only.
  Desktop: `RUSTCRAFT_HOST=1` or `RUSTCRAFT_CONNECT=ip[:port]`.
- **Progression** — breaking stone/cobblestone yields drops only with a
  pickaxe; pickaxe recipes need a crafting table within 3 blocks.

## iOS packaging

`project.yml` defines app target `RustCraft` (iOS 15+, arm64), compiles
`ios/main.m`, links `target/aarch64-apple-ios/release/librustcraft.a` plus
Metal, UIKit, QuartzCore, AudioToolbox, GameController, Security, libc++ and
uses `Info.plist`. CI (`.github/workflows/build_ipa.yml`) first runs the
Linux test job, then on macOS runs
`cargo build --release --target aarch64-apple-ios --lib`,
`xcodegen generate`, `xcodebuild archive CODE_SIGNING_ALLOWED=NO`, then zips
`Payload/RustCraft.app` into `build/RustCraft.ipa` (sideload with
AltStore/Sideloadly, which re-sign it).

## Workflow for contributors / agents

- Run `cargo fmt`, `cargo clippy --all-targets`, `cargo check`, `cargo test`
  before committing; all must be clean (no warnings). CI enforces this.
- `lib.rs` has a headless app test (`MinimalPlugins` + asset/input plugins)
  that runs every system for 30 frames; keep it passing when adding
  systems, it catches query conflicts that only panic at runtime.
- New gameplay logic goes in a pure module with unit tests next to it
  (`#[cfg(test)] mod tests`), then gets a Bevy system wrapper.
- Keep Bevy APIs at 0.15 (`Mesh3d`, `MeshMaterial3d`, `Camera3d`,
  `Node`, `Text::new`, `time.delta_secs()`).
