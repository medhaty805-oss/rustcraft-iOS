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
ios/FilePicker.m      `rc_present_import_picker()`: Files picker → mods/.inbox
assets/default_mods/  built-in Lua mods compiled in with `include_str!`
                      (lucky_block.lua, double_jump.lua)
.github/workflows/    build_ipa.yml: macOS runner builds the unsigned IPA
src/
  lib.rs              `run()` app builder, `RustCraftPlugin`, `#[bevy_main]`
  main.rs             desktop launcher
  world/
    block.rs          block registry: `BlockId(u8)` newtype, 14 built-ins
                      (`BlockId::Stone`…), custom ids ≥ 64 registered by mods;
                      lock-free atomic property tables + `BlockDef` metadata
    chunk.rs          16×256×16 `Chunk`, `ChunkPos`, coordinate helpers
    generation.rs     seeded Perlin fBm terrain, beaches, water, trees
    meshing.rs        greedy mesher → `ChunkMeshes` (opaque, translucent and
                      one mesh per textured/glowing block; world-space UVs)
    raycast.rs        voxel DDA ray cast for block picking
    daynight.rs       `DayNightCycle`: sun angle, light, sky colour
    mod.rs            `WorldPlugin`, `VoxelWorld`, chunk streaming,
                      `BlockEdited{cause: Player|Mod|Network}`, `BlockMaterials`
  player/
    physics.rs        AABB, axis-separated swept collision, gravity, jump,
                      `Tuning` (speed/jump multipliers)
    stats.rs          `PlayerStats` (health, regen, fall damage, multipliers),
                      `GameMode` (survival/creative)
    touch.rs          multi-touch: left joystick, right look, jump/break/place
    mod.rs            `PlayerPlugin`, input merge (touch + keyboard), camera,
                      `LocalPlayerId`, `DamagePlayer`/`TeleportPlayer` events,
                      `GameplayInputBlocked` (set while menus/chat are open)
  ui/
    inventory.rs      `Item` (serde, `key()`/`from_key()`), `ItemStack` (max 64),
                      36-slot `Inventory` + hotbar
    crafting.rs       shaped/shapeless `Recipe`s, smelting, `RecipeBook`,
                      JSON `RecipePack`s from mods
    keyboard.rs       `TextFields` + on-screen keyboard + physical keyboard
    menu.rs           title/pause menu, Multiplayer and Mods & Resource Packs
    chat.rs           chat & command overlay with quick-command buttons
    mod.rs            `UiPlugin`: hotbar, crosshair, status (HP, mode), HUD
                      buttons, `HudMessages`, craft/smelt panel, `Recipes`
  entities/
    mod.rs            mobs (pig, sheep, zombie, mod-defined kinds): pure AI
                      `decide()`, host simulation, `MobSnapshot` sync
  mods/
    api.rs            sandboxed Lua 5.4 `ModEngine` (mlua, vendored) → `ModAction`s
    pack.rs           `ModPackage`s: discover/import (.lua/.png/.zip), mods.json
                      toggles, textures, `install()` → registry + recipes + engine
    mod.rs            `ModsPlugin`: load at startup, hooks, menu commands,
                      import inbox, applies actions, block materials
  net/
    protocol.rs       `Packet` enum, serde + bincode (16 MiB limit)
    transport.rs      `Connection`: reliable/unreliable frames, acks, resends,
                      1000-byte fragments, de-dup; `RCFT` magic + version byte
    server.rs         socket-free `HostSession` / `ClientSession` rules
    discovery.rs      `LanServers`, `SavedServers` (servers.json), addresses
    chat.rs           `ChatLog`, slash-command parser and effects
    mod.rs            `NetPlugin`: non-blocking UDP sockets, LAN browsing,
                      event application, remote players, chat routing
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
  (`BlocksTouch` nodes) are ignored. HUD buttons: View (1st/3rd person),
  Craft, Chat, Menu. Desktop: WASD/Space, mouse look, LMB break, RMB place,
  1–9 hotbar, T or `/` chat, Esc pause menu.
- **Menus** — the app opens on a title screen (Singleplayer, Multiplayer,
  Mods & Resource Packs, Open to LAN); the Menu button / Esc opens the same
  as a pause menu. Menus rebuild only when their inputs change (signature
  string). Text fields (name, address, chat) use the on-screen keyboard on
  iOS and the physical keyboard everywhere.
- **Inventory/crafting** — 36 slots, slots 0–8 are the hotbar, stack max 64.
  Recipes are shaped patterns (trimmed before matching) or shapeless lists
  and expose ingredient totals so the touch craft panel crafts straight from
  the inventory. Smelting (sand→glass, cobblestone→stone, plus mod recipes)
  is instant but needs a furnace within 3 blocks. The panel is rebuilt
  whenever `Recipes` changes.
- **Day/night** — `time ∈ [0,1)` (0 = sunrise), default 10 min/day; drives
  `DirectionalLight` rotation/illuminance, `AmbientLight` and `ClearColor`.
- **Skins** — standard 64×64 Minecraft-layout PNG. On launch loads
  `$HOME/Documents/skin.png` (put it there with the iOS Files app; enabled by
  `UIFileSharingEnabled`), else a generated default. Invalid sizes are
  rejected with `SkinError`. Skins are synced to other players (raw RGBA in
  one `Skin` packet) and visible on yourself in third-person view.
- **Multiplayer** — see below. Desktop shortcuts: `RUSTCRAFT_HOST=1`,
  `RUSTCRAFT_CONNECT=ip[:port]`, `RUSTCRAFT_NAME=…`.
- **Progression** — blocks flagged `requires_pickaxe` (stone, cobblestone,
  furnace) drop only with a pickaxe; pickaxe recipes need a crafting table
  within 3 blocks. Survival has health (20), regen and fall damage; creative
  has infinite blocks and no damage.

## Modding engine (`src/mods/`)

- **Where content comes from:** built-in mods (`assets/default_mods/*.lua`,
  compiled in) plus `~/Documents/mods/` (`RUSTCRAFT_MODS_DIR` overrides it on
  desktop). A mod is a single `name.lua` or a folder/zip:
  ```
  mods/my_pack/  main.lua (runs first), other *.lua, blocks.json,
                 recipes.json ({"crafting": [...], "smelting": [...]}),
                 textures/*.png (≤256 px, sampled with repeat + nearest)
  mods/mods.json { "disabled": ["name", ...] }   (menu toggles)
  mods/.inbox/   files picked in the Files app, imported once per second
  ```
  A disk mod overrides a built-in with the same name. Zips are checked for
  path traversal and a single top-level folder is flattened.
- **Lua API** (globals; documented at the top of `mods/api.rs`):
  `register_block{id, name, hardness, texture_png, light_level, color,
  drops, solid, transparent}`, `register_recipe{pattern, key | ingredients,
  output, count}`, `register_smelting{input, output}`, hooks
  `on_block_break`, `on_block_place`, `on_player_tick`,
  `on_chat_command(name, fn(args, player))`, actions `spawn_entity`,
  `set_player_speed/jump/health/velocity`, `hud_message`, `broadcast`,
  `give_item`, `set_block`, and `get_block` inside handlers.
- **Sandbox:** only table/string/math/utf8/coroutine libs; no `io`, `os`,
  `package`, `debug`, `load*`, `dofile`, `collectgarbage`. An instruction
  hook aborts a script load after 250 ms and a hook call after 30 ms.
  API calls queue `ModAction`s; `apply_mod_actions` applies them (pure
  engine, Bevy wrapper). Custom blocks get ids 64+ in install order.
- **Rendering:** blocks with a texture or `light_level > 0` get their own
  material (texture, emissive glow — glow does not cast real light).
- **Authority:** the Lua engine is a non-send resource. Single player and the
  host run every hook (`ModAuthority(true)`); clients receive the host's
  enabled `ModPackage`s in `Welcome`, install them (same block ids, recipes,
  textures) and run only `on_player_tick` locally for responsive movement.
  Leaving restores the local mods (`ModCommand::RestoreLocal`).

## Multiplayer (`src/net/`)

- **Transport:** non-blocking `std::net::UdpSocket`, port **19132**. Every
  datagram is `b"RCFT" + version + bincode(Frame)`. Positions, mobs and
  discovery are unreliable; everything else is acked and resent (0.25 s,
  up to 60 tries). Packets above 1000 bytes are fragmented (skins, mod
  content), each fragment acked individually; sends are paced per frame.
- **Open to LAN / Host:** binds 19132 and answers connectionless `Discover`
  probes with `ServerInfo` (name, players, mods). Browsing (only while the
  Multiplayer screen is open) probes every 2 s: the broadcast address,
  loopback and a unicast sweep of the local /24 — iOS blocks broadcasts
  without a special entitlement, so the sweep is what finds hosts there.
  Saved servers live in `~/Documents/servers.json`; the name in `name.txt`.
- **Session flow:** `Hello{name, skin}` → `Welcome{id, seed, time, mode,
  spawn, content}` → client installs content, regenerates terrain from the
  seed, then sends `Ready` (one frame later) → host sends the block log
  (`BlockBatch`, chunk deltas) and everyone's `PlayerJoined{skin}`.
  The client backs up its own world (seed + edits) and restores it on leave.
- **Sync:** `PlayerState` at 20 Hz (position, yaw/pitch, walk speed, arm
  swing, held item → limb animation on remote models), `BlockChange`
  (host validates and relays), `Mobs` snapshots at 10 Hz (host simulates),
  `TimeSync` every 10 s, `KeepAlive`; peers time out after 15 s.
  Host ids come from the sender address, never from packet contents.
- **Chat & commands:** clients send every line to the host; the host runs
  `/tp x y z` (`~` relative), `/gamemode survival|creative`, `/give item
  [count]`, `/time set day|noon|night|midnight|0-24000`, `/help` and mod
  commands for whoever typed them, and replies or broadcasts. Mod actions
  aimed at remote players become `Hud`/`GiveItem`/`ModifyPlayer`/`ChatMessage`
  packets; zombie hits become `Damage`. Every player may run commands (LAN
  sandbox, no permissions).

## iOS packaging

`project.yml` defines app target `RustCraft` (iOS 15+, arm64), compiles
`ios/main.m`, links `target/aarch64-apple-ios/release/librustcraft.a` plus
Metal, UIKit, QuartzCore, AudioToolbox, GameController, Security, libc++ and
uses `Info.plist`. `ios/FilePicker.m` (ARC, UniformTypeIdentifiers) shows
`UIDocumentPickerViewController` for mod imports. CI (`.github/workflows/build_ipa.yml`) first runs the
Linux test job, then on macOS runs
`cargo build --release --target aarch64-apple-ios --lib`,
`xcodegen generate`, `xcodebuild archive CODE_SIGNING_ALLOWED=NO`, then zips
`Payload/RustCraft.app` into `build/RustCraft.ipa` (sideload with
AltStore/Sideloadly, which re-sign it).

## Workflow for contributors / agents

- Run `cargo fmt`, `cargo clippy --all-targets`, `cargo check`, `cargo test`
  before committing; all must be clean (no warnings). CI enforces this.
- `lib.rs` has headless app tests (`MinimalPlugins` + asset/input plugins):
  one runs every system for 30 frames, another runs a host app and a client
  app over loopback UDP (join, models, block edit, `/time set`, leave). Keep
  them passing when adding systems; they catch query conflicts and wiring
  bugs that only show up at runtime. Tests that touch the global block
  registry take `world::block::TEST_REGISTRY_LOCK`.
- Bevy systems are limited to 16 parameters: group resources in tuples.
- New gameplay logic goes in a pure module with unit tests next to it
  (`#[cfg(test)] mod tests`), then gets a Bevy system wrapper.
- Keep Bevy APIs at 0.15 (`Mesh3d`, `MeshMaterial3d`, `Camera3d`,
  `Node`, `Text::new`, `time.delta_secs()`).
