//! The embedded Lua 5.4 runtime and the modding API it exposes.
//!
//! Scripts run in a sandbox (no `io`, `os`, `package`, `debug`, `dofile`,
//! `loadfile`) with a per-call time budget, so a broken mod cannot freeze or
//! escape the game. API calls never touch the game directly: they queue
//! [`ModAction`]s (and registrations) that the Bevy layer applies, which keeps
//! this module engine-independent and unit-testable.
//!
//! Lua API (all globals):
//! ```lua
//! register_block({ id = "lucky_block", name = "Lucky Block", hardness = 0.5,
//!                  texture_png = "textures/lucky_block.png", light_level = 8,
//!                  color = {1, 0.8, 0.1}, drops = "none" })
//! register_recipe({ pattern = {"PP", "PP"}, key = { P = "planks" }, output = "crafting_table" })
//! register_recipe({ ingredients = {"dirt", "sand"}, output = "grass", count = 2 })
//! register_smelting({ input = "sand", output = "glass" })
//! on_block_break(function(e) ... end)   -- e.player, e.x, e.y, e.z, e.block
//! on_block_place(function(e) ... end)
//! on_player_tick(function(p) ... end)    -- p.id, p.x/y/z, p.vx/vy/vz, p.on_ground,
//!                                        -- p.jump_pressed, p.jump_held, p.health, p.dt
//! on_chat_command("name", function(args, p) ... end)
//! spawn_entity("pig", x, y, z)
//! set_player_speed(mult [, player]) / set_player_jump(mult [, player])
//! set_player_health(hp [, player]) / set_player_velocity(vx, vy, vz [, player]) -- nil keeps
//! hud_message(text [, player]) / broadcast(text) / give_item(item, count [, player])
//! set_block(x, y, z, "stone") / get_block(x, y, z) -> "stone" (inside event handlers)
//! ```
//! `player` defaults to the player that triggered the current event.

use crate::ui::crafting::{RecipeDef, RecipePack, SmeltingDef};
use bevy::math::{IVec3, Vec3};
use mlua::{Function, HookTriggers, Lua, LuaOptions, LuaSerdeExt, StdLib, Table, Value, VmState};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Time a script may run per load or event before it is aborted.
pub const SCRIPT_BUDGET: Duration = Duration::from_millis(250);
pub const HOOK_BUDGET: Duration = Duration::from_millis(30);

fn default_hardness() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

/// A block definition from `blocks.json` or `register_block`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockSpec {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_hardness")]
    pub hardness: f32,
    #[serde(default)]
    pub texture_png: Option<String>,
    #[serde(default)]
    pub light_level: u8,
    /// sRGB colour (3 or 4 components, 0–1).
    #[serde(default)]
    pub color: Option<Vec<f32>>,
    #[serde(default = "yes")]
    pub solid: bool,
    #[serde(default)]
    pub transparent: bool,
    /// Item key dropped when broken; `"none"` for nothing; default itself.
    #[serde(default)]
    pub drops: Option<String>,
    #[serde(default)]
    pub requires_pickaxe: bool,
}

/// A side effect requested by a mod.
#[derive(Clone, Debug, PartialEq)]
pub enum ModAction {
    Hud {
        player: u32,
        text: String,
    },
    Broadcast {
        text: String,
    },
    Give {
        player: u32,
        item: String,
        count: u32,
    },
    SetBlock {
        pos: IVec3,
        block: String,
    },
    SpawnEntity {
        kind: String,
        pos: Vec3,
    },
    SetSpeed {
        player: u32,
        value: f32,
    },
    SetJump {
        player: u32,
        value: f32,
    },
    SetHealth {
        player: u32,
        value: f32,
    },
    SetVelocity {
        player: u32,
        velocity: [Option<f32>; 3],
    },
}

/// Player state passed to `on_player_tick`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TickState {
    pub player: u32,
    pub position: Vec3,
    pub velocity: Vec3,
    pub on_ground: bool,
    pub jump_pressed: bool,
    pub jump_held: bool,
    pub health: f32,
    pub dt: f32,
}

#[derive(Default)]
struct Hooks {
    block_break: Vec<(String, Function)>,
    block_place: Vec<(String, Function)>,
    player_tick: Vec<(String, Function)>,
    commands: Vec<(String, String, Function)>,
}

#[derive(Default)]
struct Shared {
    current_mod: RefCell<String>,
    current_player: Cell<u32>,
    blocks: RefCell<Vec<(String, BlockSpec)>>,
    recipes: RefCell<RecipePack>,
    hooks: RefCell<Hooks>,
    actions: RefCell<Vec<ModAction>>,
    log: RefCell<Vec<String>>,
    deadline: Cell<Option<Instant>>,
}

impl Shared {
    fn push(&self, action: ModAction) {
        let mut actions = self.actions.borrow_mut();
        // A runaway script should not flood the game.
        if actions.len() < 4096 {
            actions.push(action);
        }
    }

    fn player_or_current(&self, player: Option<u32>) -> u32 {
        player.unwrap_or_else(|| self.current_player.get())
    }
}

/// One Lua state holding every loaded mod.
pub struct ModEngine {
    lua: Lua,
    shared: Rc<Shared>,
}

impl ModEngine {
    pub fn new() -> Result<Self, String> {
        let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::COROUTINE;
        let lua = Lua::new_with(libs, LuaOptions::default()).map_err(|e| e.to_string())?;
        let engine = ModEngine {
            lua,
            shared: Rc::new(Shared::default()),
        };
        engine.install_api().map_err(|e| e.to_string())?;
        let shared = engine.shared.clone();
        engine.lua.set_hook(
            HookTriggers::new().every_nth_instruction(10_000),
            move |_, _| match shared.deadline.get() {
                Some(deadline) if Instant::now() > deadline => {
                    Err(mlua::Error::runtime("script exceeded its time budget"))
                }
                _ => Ok(VmState::Continue),
            },
        );
        Ok(engine)
    }

    fn install_api(&self) -> mlua::Result<()> {
        let lua = &self.lua;
        let g = lua.globals();
        for name in ["dofile", "loadfile", "load", "collectgarbage"] {
            g.set(name, Value::Nil)?;
        }

        let s = self.shared.clone();
        g.set(
            "print",
            lua.create_function(move |lua, args: mlua::Variadic<Value>| {
                let text: Vec<String> = args
                    .iter()
                    .map(|v| match lua.coerce_string(v.clone()) {
                        Ok(Some(s)) => s.to_string_lossy(),
                        _ => match v {
                            Value::Nil => "nil".into(),
                            Value::Boolean(b) => b.to_string(),
                            other => other.type_name().to_string(),
                        },
                    })
                    .collect();
                let line = format!("[{}] {}", s.current_mod.borrow(), text.join(" "));
                s.log.borrow_mut().push(line);
                Ok(())
            })?,
        )?;

        let s = self.shared.clone();
        g.set(
            "register_block",
            lua.create_function(move |lua, table: Table| {
                let spec: BlockSpec = lua.from_value(Value::Table(table))?;
                s.blocks
                    .borrow_mut()
                    .push((s.current_mod.borrow().clone(), spec));
                Ok(())
            })?,
        )?;
        let s = self.shared.clone();
        g.set(
            "register_recipe",
            lua.create_function(move |lua, table: Table| {
                let def: RecipeDef = lua.from_value(Value::Table(table))?;
                s.recipes.borrow_mut().crafting.push(def);
                Ok(())
            })?,
        )?;
        let s = self.shared.clone();
        g.set(
            "register_smelting",
            lua.create_function(move |lua, table: Table| {
                let def: SmeltingDef = lua.from_value(Value::Table(table))?;
                s.recipes.borrow_mut().smelting.push(def);
                Ok(())
            })?,
        )?;

        macro_rules! hook {
            ($name:literal, $field:ident) => {{
                let s = self.shared.clone();
                g.set(
                    $name,
                    lua.create_function(move |_, f: Function| {
                        let m = s.current_mod.borrow().clone();
                        s.hooks.borrow_mut().$field.push((m, f));
                        Ok(())
                    })?,
                )?;
            }};
        }
        hook!("on_block_break", block_break);
        hook!("on_block_place", block_place);
        hook!("on_player_tick", player_tick);

        let s = self.shared.clone();
        g.set(
            "on_chat_command",
            lua.create_function(move |_, (name, f): (String, Function)| {
                let name = name.trim_start_matches('/').to_ascii_lowercase();
                let m = s.current_mod.borrow().clone();
                s.hooks.borrow_mut().commands.push((name, m, f));
                Ok(())
            })?,
        )?;

        let s = self.shared.clone();
        g.set(
            "spawn_entity",
            lua.create_function(move |_, (kind, x, y, z): (String, f32, f32, f32)| {
                s.push(ModAction::SpawnEntity {
                    kind,
                    pos: Vec3::new(x, y, z),
                });
                Ok(())
            })?,
        )?;

        macro_rules! player_value {
            ($name:literal, $variant:ident) => {{
                let s = self.shared.clone();
                g.set(
                    $name,
                    lua.create_function(move |_, (value, player): (f32, Option<u32>)| {
                        if !value.is_finite() {
                            return Err(mlua::Error::runtime("value must be a finite number"));
                        }
                        s.push(ModAction::$variant {
                            player: s.player_or_current(player),
                            value,
                        });
                        Ok(())
                    })?,
                )?;
            }};
        }
        player_value!("set_player_speed", SetSpeed);
        player_value!("set_player_jump", SetJump);
        player_value!("set_player_health", SetHealth);

        let s = self.shared.clone();
        g.set(
            "set_player_velocity",
            lua.create_function(
                move |_,
                      (vx, vy, vz, player): (
                    Option<f32>,
                    Option<f32>,
                    Option<f32>,
                    Option<u32>,
                )| {
                    s.push(ModAction::SetVelocity {
                        player: s.player_or_current(player),
                        velocity: [vx, vy, vz],
                    });
                    Ok(())
                },
            )?,
        )?;

        let s = self.shared.clone();
        g.set(
            "hud_message",
            lua.create_function(move |_, (text, player): (String, Option<u32>)| {
                s.push(ModAction::Hud {
                    player: s.player_or_current(player),
                    text,
                });
                Ok(())
            })?,
        )?;
        let s = self.shared.clone();
        g.set(
            "broadcast",
            lua.create_function(move |_, text: String| {
                s.push(ModAction::Broadcast { text });
                Ok(())
            })?,
        )?;
        let s = self.shared.clone();
        g.set(
            "give_item",
            lua.create_function(
                move |_, (item, count, player): (String, Option<u32>, Option<u32>)| {
                    s.push(ModAction::Give {
                        player: s.player_or_current(player),
                        item,
                        count: count.unwrap_or(1).clamp(1, 64 * 36),
                    });
                    Ok(())
                },
            )?,
        )?;
        let s = self.shared.clone();
        g.set(
            "set_block",
            lua.create_function(move |_, (x, y, z, block): (i32, i32, i32, String)| {
                s.push(ModAction::SetBlock {
                    pos: IVec3::new(x, y, z),
                    block,
                });
                Ok(())
            })?,
        )?;
        g.set(
            "get_block",
            lua.create_function(|_, _: mlua::MultiValue| -> mlua::Result<()> {
                Err(mlua::Error::runtime(
                    "get_block is only available inside event handlers",
                ))
            })?,
        )?;
        Ok(())
    }

    /// Runs a script for `mod_name`. Errors are returned as readable text.
    pub fn load_script(
        &self,
        mod_name: &str,
        chunk_name: &str,
        source: &str,
    ) -> Result<(), String> {
        *self.shared.current_mod.borrow_mut() = mod_name.to_string();
        self.shared.current_player.set(0);
        self.shared
            .deadline
            .set(Some(Instant::now() + SCRIPT_BUDGET));
        let result = self
            .lua
            .load(source)
            .set_name(format!("@{mod_name}/{chunk_name}"))
            .exec();
        self.shared.deadline.set(None);
        result.map_err(|e| format!("{mod_name}/{chunk_name}: {e}"))
    }

    /// Blocks and recipes registered by scripts since the last call.
    pub fn take_registrations(&self) -> (Vec<(String, BlockSpec)>, RecipePack) {
        (
            std::mem::take(&mut *self.shared.blocks.borrow_mut()),
            std::mem::take(&mut *self.shared.recipes.borrow_mut()),
        )
    }

    pub fn take_actions(&self) -> Vec<ModAction> {
        std::mem::take(&mut *self.shared.actions.borrow_mut())
    }

    /// Script `print` output and runtime errors since the last call.
    pub fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.shared.log.borrow_mut())
    }

    /// Names of chat commands registered by mods.
    pub fn commands(&self) -> Vec<String> {
        self.shared
            .hooks
            .borrow()
            .commands
            .iter()
            .map(|c| c.0.clone())
            .collect()
    }

    pub fn hook_counts(&self) -> [usize; 4] {
        let h = self.shared.hooks.borrow();
        [
            h.block_break.len(),
            h.block_place.len(),
            h.player_tick.len(),
            h.commands.len(),
        ]
    }

    /// Calls `f` with `get_block` bound to `world` for the duration.
    fn with_world<R>(&self, world: &dyn Fn(IVec3) -> String, f: impl FnOnce(&Lua) -> R) -> R {
        let lua = &self.lua;
        let mut f = Some(f);
        let mut out = None;
        let result = lua.scope(|scope| {
            let get = scope
                .create_function(|_, (x, y, z): (i32, i32, i32)| Ok(world(IVec3::new(x, y, z))))?;
            let previous: Value = lua.globals().get("get_block")?;
            lua.globals().set("get_block", get)?;
            out = Some((f.take().unwrap())(lua));
            lua.globals().set("get_block", previous)?;
            Ok(())
        });
        if let Err(e) = result {
            self.shared
                .log
                .borrow_mut()
                .push(format!("scope error: {e}"));
        }
        match out {
            Some(r) => r,
            // The scope failed before running `f`: run it without world access.
            None => (f.take().unwrap())(lua),
        }
    }

    fn call_hooks(&self, which: fn(&Hooks) -> &Vec<(String, Function)>, player: u32, arg: Table) {
        let hooks: Vec<(String, Function)> = which(&self.shared.hooks.borrow()).clone();
        for (mod_name, f) in hooks {
            *self.shared.current_mod.borrow_mut() = mod_name.clone();
            self.shared.current_player.set(player);
            self.shared.deadline.set(Some(Instant::now() + HOOK_BUDGET));
            if let Err(e) = f.call::<()>(arg.clone()) {
                self.shared
                    .log
                    .borrow_mut()
                    .push(format!("{mod_name}: {e}"));
            }
            self.shared.deadline.set(None);
        }
    }

    fn block_event(&self, player: u32, pos: IVec3, block: &str) -> mlua::Result<Table> {
        let t = self.lua.create_table()?;
        t.set("player", player)?;
        t.set("x", pos.x)?;
        t.set("y", pos.y)?;
        t.set("z", pos.z)?;
        t.set("block", block)?;
        Ok(t)
    }

    pub fn fire_block_break(
        &self,
        player: u32,
        pos: IVec3,
        block: &str,
        world: &dyn Fn(IVec3) -> String,
    ) -> Vec<ModAction> {
        if self.shared.hooks.borrow().block_break.is_empty() {
            return Vec::new();
        }
        if let Ok(event) = self.block_event(player, pos, block) {
            self.with_world(world, |_| {
                self.call_hooks(|h| &h.block_break, player, event)
            });
        }
        self.take_actions()
    }

    pub fn fire_block_place(
        &self,
        player: u32,
        pos: IVec3,
        block: &str,
        world: &dyn Fn(IVec3) -> String,
    ) -> Vec<ModAction> {
        if self.shared.hooks.borrow().block_place.is_empty() {
            return Vec::new();
        }
        if let Ok(event) = self.block_event(player, pos, block) {
            self.with_world(world, |_| {
                self.call_hooks(|h| &h.block_place, player, event)
            });
        }
        self.take_actions()
    }

    pub fn fire_player_tick(
        &self,
        state: &TickState,
        world: &dyn Fn(IVec3) -> String,
    ) -> Vec<ModAction> {
        if self.shared.hooks.borrow().player_tick.is_empty() {
            return Vec::new();
        }
        let build = || -> mlua::Result<Table> {
            let t = self.lua.create_table()?;
            t.set("id", state.player)?;
            t.set("x", state.position.x)?;
            t.set("y", state.position.y)?;
            t.set("z", state.position.z)?;
            t.set("vx", state.velocity.x)?;
            t.set("vy", state.velocity.y)?;
            t.set("vz", state.velocity.z)?;
            t.set("on_ground", state.on_ground)?;
            t.set("jump_pressed", state.jump_pressed)?;
            t.set("jump_held", state.jump_held)?;
            t.set("health", state.health)?;
            t.set("dt", state.dt)?;
            Ok(t)
        };
        if let Ok(t) = build() {
            self.with_world(world, |_| {
                self.call_hooks(|h| &h.player_tick, state.player, t)
            });
        }
        self.take_actions()
    }

    /// Runs a mod chat command. Returns `None` if no mod registered `name`.
    pub fn fire_command(
        &self,
        name: &str,
        args: &[String],
        player: u32,
        player_name: &str,
        position: Vec3,
        world: &dyn Fn(IVec3) -> String,
    ) -> Option<Vec<ModAction>> {
        let name = name.trim_start_matches('/').to_ascii_lowercase();
        let handler = self
            .shared
            .hooks
            .borrow()
            .commands
            .iter()
            .find(|c| c.0 == name)
            .map(|c| (c.1.clone(), c.2.clone()))?;
        let (mod_name, f) = handler;
        let run = || -> mlua::Result<()> {
            let arg_table = self.lua.create_sequence_from(args.iter().cloned())?;
            let ctx = self.lua.create_table()?;
            ctx.set("id", player)?;
            ctx.set("player", player)?;
            ctx.set("name", player_name)?;
            ctx.set("x", position.x)?;
            ctx.set("y", position.y)?;
            ctx.set("z", position.z)?;
            *self.shared.current_mod.borrow_mut() = mod_name.clone();
            self.shared.current_player.set(player);
            self.shared.deadline.set(Some(Instant::now() + HOOK_BUDGET));
            let r = self.with_world(world, |_| f.call::<()>((arg_table, ctx)));
            self.shared.deadline.set(None);
            r
        };
        if let Err(e) = run() {
            self.shared
                .log
                .borrow_mut()
                .push(format!("{mod_name}: /{name}: {e}"));
            self.shared.push(ModAction::Hud {
                player,
                text: format!("/{name} failed: {e}"),
            });
        }
        Some(self.take_actions())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world(_: IVec3) -> String {
        "stone".into()
    }

    #[test]
    fn registers_blocks_and_recipes() {
        let engine = ModEngine::new().unwrap();
        engine
            .load_script(
                "test",
                "main.lua",
                r#"
                register_block({ id = "ruby_ore", name = "Ruby Ore", hardness = 3, light_level = 4,
                                 color = {0.8, 0.1, 0.2}, requires_pickaxe = true })
                register_recipe({ pattern = {"RR", "RR"}, key = { R = "ruby_ore" }, output = "glass", count = 2 })
                register_recipe({ ingredients = {"dirt"}, output = "sand" })
                register_smelting({ input = "ruby_ore", output = "glass" })
            "#,
            )
            .unwrap();
        let (blocks, recipes) = engine.take_registrations();
        assert_eq!(blocks.len(), 1);
        let (owner, spec) = &blocks[0];
        assert_eq!(owner, "test");
        assert_eq!(spec.id, "ruby_ore");
        assert_eq!(spec.light_level, 4);
        assert!(spec.solid && spec.requires_pickaxe);
        assert_eq!(recipes.crafting.len(), 2);
        assert_eq!(recipes.crafting[0].count, 2);
        assert_eq!(recipes.crafting[1].ingredients, vec!["dirt".to_string()]);
        assert_eq!(recipes.smelting.len(), 1);
    }

    #[test]
    fn event_hooks_produce_actions() {
        let engine = ModEngine::new().unwrap();
        engine
            .load_script(
                "lucky",
                "main.lua",
                r#"
                on_block_break(function(e)
                    if e.block == "stone" then
                        give_item("dirt", 3)
                        hud_message("broke stone at " .. e.x .. "," .. e.y .. "," .. e.z)
                        spawn_entity("pig", e.x, e.y + 1, e.z)
                        set_block(e.x, e.y, e.z, get_block(e.x, e.y - 1, e.z))
                    end
                end)
                on_block_place(function(e) set_player_speed(2.0) end)
            "#,
            )
            .unwrap();
        let actions = engine.fire_block_break(7, IVec3::new(1, 2, 3), "stone", &world);
        assert_eq!(
            actions,
            vec![
                ModAction::Give {
                    player: 7,
                    item: "dirt".into(),
                    count: 3
                },
                ModAction::Hud {
                    player: 7,
                    text: "broke stone at 1,2,3".into()
                },
                ModAction::SpawnEntity {
                    kind: "pig".into(),
                    pos: Vec3::new(1.0, 3.0, 3.0)
                },
                ModAction::SetBlock {
                    pos: IVec3::new(1, 2, 3),
                    block: "stone".into()
                },
            ]
        );
        assert!(engine
            .fire_block_break(7, IVec3::ZERO, "dirt", &world)
            .is_empty());
        let actions = engine.fire_block_place(2, IVec3::ZERO, "dirt", &world);
        assert_eq!(
            actions,
            vec![ModAction::SetSpeed {
                player: 2,
                value: 2.0
            }]
        );
        assert_eq!(engine.hook_counts(), [1, 1, 0, 0]);
    }

    #[test]
    fn player_tick_and_velocity() {
        let engine = ModEngine::new().unwrap();
        engine
            .load_script(
                "dj",
                "main.lua",
                r#"
                on_player_tick(function(p)
                    if p.jump_pressed and not p.on_ground then set_player_velocity(nil, 9, nil) end
                end)
            "#,
            )
            .unwrap();
        let mut state = TickState {
            player: 0,
            jump_pressed: true,
            on_ground: true,
            ..Default::default()
        };
        assert!(engine.fire_player_tick(&state, &world).is_empty());
        state.on_ground = false;
        assert_eq!(
            engine.fire_player_tick(&state, &world),
            vec![ModAction::SetVelocity {
                player: 0,
                velocity: [None, Some(9.0), None]
            }]
        );
    }

    #[test]
    fn chat_commands() {
        let engine = ModEngine::new().unwrap();
        engine
            .load_script(
                "cmd",
                "main.lua",
                r#"
                on_chat_command("/heal", function(args, p)
                    set_player_health(tonumber(args[1]) or 20)
                    hud_message("healed " .. p.name)
                end)
            "#,
            )
            .unwrap();
        assert_eq!(engine.commands(), vec!["heal".to_string()]);
        let actions = engine
            .fire_command("heal", &["5".into()], 3, "Alex", Vec3::ZERO, &world)
            .unwrap();
        assert_eq!(
            actions[0],
            ModAction::SetHealth {
                player: 3,
                value: 5.0
            }
        );
        assert_eq!(
            actions[1],
            ModAction::Hud {
                player: 3,
                text: "healed Alex".into()
            }
        );
        assert!(engine
            .fire_command("nope", &[], 0, "x", Vec3::ZERO, &world)
            .is_none());
    }

    #[test]
    fn sandbox_and_errors() {
        let engine = ModEngine::new().unwrap();
        for forbidden in [
            "io.open('x')",
            "os.execute('ls')",
            "dofile('x')",
            "require('x')",
            "debug.getinfo(1)",
        ] {
            assert!(
                engine.load_script("evil", "main.lua", forbidden).is_err(),
                "{forbidden} should fail"
            );
        }
        let err = engine
            .load_script("broken", "main.lua", "this is not lua")
            .unwrap_err();
        assert!(err.starts_with("broken/main.lua"), "{err}");
        assert!(engine
            .load_script("bad", "main.lua", "register_block({ name = 'no id' })")
            .is_err());
        assert!(engine
            .load_script("bad", "main.lua", "get_block(0, 0, 0)")
            .is_err());
    }

    #[test]
    fn infinite_loops_are_stopped() {
        let engine = ModEngine::new().unwrap();
        let start = Instant::now();
        let err = engine
            .load_script("loop", "main.lua", "while true do end")
            .unwrap_err();
        assert!(err.contains("time budget"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(5));

        engine
            .load_script(
                "loop",
                "tick.lua",
                "on_player_tick(function() while true do end end)",
            )
            .unwrap();
        engine.fire_player_tick(&TickState::default(), &world);
        let log = engine.take_log();
        assert!(log.iter().any(|l| l.contains("time budget")), "{log:?}");
    }

    #[test]
    fn print_goes_to_log() {
        let engine = ModEngine::new().unwrap();
        engine
            .load_script("hello", "main.lua", "print('hi', 42)")
            .unwrap();
        assert_eq!(engine.take_log(), vec!["[hello] hi 42".to_string()]);
    }
}
