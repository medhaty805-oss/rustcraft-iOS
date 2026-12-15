//! Mod packages: discovery on disk, import, enable/disable config and
//! installation into the block registry and recipe book.
//!
//! Layout of `~/Documents/mods/` (the iOS Files app shows `Documents`):
//! ```text
//! mods/
//!   my_mod.lua                 single-file Lua mod
//!   my_pack/                   folder mod / resource pack
//!     main.lua (+ other .lua)  scripts, main.lua runs first
//!     blocks.json              [ { "id": "...", "name": "...", ... } ]
//!     recipes.json             { "crafting": [...], "smelting": [...] }
//!     textures/grass.png       textures; a file named after a block key
//!                              re-textures that block (resource pack)
//!   mods.json                  { "disabled": ["my_pack"] }
//! ```

use super::api::{BlockSpec, ModEngine};
use crate::ui::crafting::{RecipeBook, RecipePack};
use crate::world::block::{self, BlockDef, BlockId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_TEXTURE_SIZE: u32 = 256;
pub const MAX_PACKAGE_BYTES: usize = 4 * 1024 * 1024;

/// Built-in example mods, embedded so they work without bundled files.
pub const BUILTIN_MODS: [(&str, &str); 2] = [
    (
        "lucky_block",
        include_str!("../../assets/default_mods/lucky_block.lua"),
    ),
    (
        "double_jump",
        include_str!("../../assets/default_mods/double_jump.lua"),
    ),
];

/// Everything a mod consists of, held in memory. This is also what a host
/// sends to joining players so they run the same content.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModPackage {
    pub name: String,
    pub builtin: bool,
    /// (file name, source), executed in order.
    pub scripts: Vec<(String, String)>,
    pub blocks_json: Option<String>,
    pub recipes_json: Option<String>,
    /// (relative path like `textures/grass.png`, PNG bytes).
    pub textures: Vec<(String, Vec<u8>)>,
}

impl ModPackage {
    pub fn size_bytes(&self) -> usize {
        self.scripts.iter().map(|s| s.1.len()).sum::<usize>()
            + self.blocks_json.as_ref().map_or(0, String::len)
            + self.recipes_json.as_ref().map_or(0, String::len)
            + self.textures.iter().map(|t| t.1.len()).sum::<usize>()
    }

    pub fn kind(&self) -> &'static str {
        match (
            self.scripts.is_empty(),
            self.textures.is_empty() && self.blocks_json.is_none(),
        ) {
            (false, _) => "Lua mod",
            (true, false) => "Resource pack",
            (true, true) => "Data pack",
        }
    }
}

pub fn builtin_packages() -> Vec<ModPackage> {
    BUILTIN_MODS
        .iter()
        .map(|(name, source)| ModPackage {
            name: name.to_string(),
            builtin: true,
            scripts: vec![(format!("{name}.lua"), source.to_string())],
            ..Default::default()
        })
        .collect()
}

/// `~/Documents` (the app sandbox's Documents folder on iOS).
pub fn documents_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Documents"))
}

pub fn mods_dir() -> Option<PathBuf> {
    documents_dir().map(|d| d.join("mods"))
}

fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "mod".into()
    } else {
        trimmed
    }
}

/// Loads a single `.lua` file as a package.
pub fn load_lua_file(path: &Path) -> Result<ModPackage, String> {
    let source = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("mod");
    Ok(ModPackage {
        name: sanitize_name(stem),
        scripts: vec![(format!("{stem}.lua"), source)],
        ..Default::default()
    })
}

/// Loads a folder mod / resource pack.
pub fn load_package_dir(dir: &Path) -> Result<ModPackage, String> {
    let name = dir.file_name().and_then(|s| s.to_str()).unwrap_or("pack");
    let mut package = ModPackage {
        name: sanitize_name(name),
        ..Default::default()
    };
    let read = |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()));
    let mut scripts: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "lua"))
        .collect();
    scripts.sort_by_key(|p| (p.file_name().is_none_or(|n| n != "main.lua"), p.clone()));
    for script in scripts {
        let file = script.file_name().unwrap().to_string_lossy().to_string();
        package.scripts.push((file, read(&script)?));
    }
    let blocks = dir.join("blocks.json");
    if blocks.is_file() {
        package.blocks_json = Some(read(&blocks)?);
    }
    let recipes = dir.join("recipes.json");
    if recipes.is_file() {
        package.recipes_json = Some(read(&recipes)?);
    }
    let textures = dir.join("textures");
    if textures.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&textures)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
            .collect();
        files.sort();
        for file in files {
            let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let rel = format!("textures/{}", file.file_name().unwrap().to_string_lossy());
            package.textures.push((rel, bytes));
        }
    }
    if package.size_bytes() > MAX_PACKAGE_BYTES {
        return Err(format!(
            "{}: larger than {} MB",
            package.name,
            MAX_PACKAGE_BYTES / (1024 * 1024)
        ));
    }
    Ok(package)
}

/// Finds every package in a mods folder (sorted by name for stable ids).
pub fn scan_dir(dir: &Path) -> (Vec<ModPackage>, Vec<String>) {
    let mut packages = Vec::new();
    let mut errors = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (packages, errors);
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let hidden = path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if hidden {
            continue;
        }
        let result = if path.is_dir() {
            load_package_dir(&path).map(Some)
        } else if path.extension().is_some_and(|e| e == "lua") {
            load_lua_file(&path).map(Some)
        } else {
            Ok(None)
        };
        match result {
            Ok(Some(p)) => packages.push(p),
            Ok(None) => {}
            Err(e) => errors.push(e),
        }
    }
    (packages, errors)
}

/// Built-ins plus disk packages; a disk package with a built-in's name
/// replaces it.
pub fn discover(dir: Option<&Path>) -> (Vec<ModPackage>, Vec<String>) {
    let (disk, errors) = dir.map(scan_dir).unwrap_or_default();
    let mut all: Vec<ModPackage> = builtin_packages()
        .into_iter()
        .filter(|b| !disk.iter().any(|d| d.name == b.name))
        .collect();
    all.extend(disk);
    (all, errors)
}

/// Which mods are switched off (`mods/mods.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModConfig {
    #[serde(default)]
    pub disabled: BTreeSet<String>,
}

impl ModConfig {
    pub fn load(dir: &Path) -> ModConfig {
        std::fs::read_to_string(dir.join("mods.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("mods.json"), json).map_err(|e| e.to_string())
    }

    pub fn is_enabled(&self, name: &str) -> bool {
        !self.disabled.contains(name)
    }

    pub fn toggle(&mut self, name: &str) -> bool {
        if !self.disabled.remove(name) {
            self.disabled.insert(name.to_string());
            false
        } else {
            true
        }
    }
}

/// Copies a picked file into the mods folder. `.lua` files become
/// single-file mods, `.zip` archives are extracted into a folder,
/// `.png` textures and `blocks.json` / `recipes.json` go into the
/// `imported` resource pack. Returns a description of what was installed.
pub fn import_file(source: &Path, mods: &Path) -> Result<String, String> {
    let file_name = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("file has no name")?
        .to_string();
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let stem = sanitize_name(source.file_stem().and_then(|s| s.to_str()).unwrap_or("mod"));
    std::fs::create_dir_all(mods).map_err(|e| e.to_string())?;
    match ext.as_str() {
        "lua" => {
            std::fs::copy(source, mods.join(format!("{stem}.lua"))).map_err(|e| e.to_string())?;
            Ok(format!("Installed Lua mod '{stem}'"))
        }
        "zip" => {
            let bytes = std::fs::read(source).map_err(|e| e.to_string())?;
            let dest = mods.join(&stem);
            let count = extract_zip(&bytes, &dest)?;
            Ok(format!("Extracted {count} files into '{stem}'"))
        }
        "png" => {
            let dir = mods.join("imported").join("textures");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::copy(source, dir.join(file_name.to_ascii_lowercase()))
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Added texture '{file_name}' to the 'imported' pack"
            ))
        }
        "json" if matches!(file_name.as_str(), "blocks.json" | "recipes.json") => {
            let dir = mods.join("imported");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::copy(source, dir.join(&file_name)).map_err(|e| e.to_string())?;
            Ok(format!("Added {file_name} to the 'imported' pack"))
        }
        _ => Err(format!("unsupported file type: {file_name}")),
    }
}

/// Extracts a mod archive. Entries that would escape `dest` (zip-slip) are
/// rejected. A single top-level folder inside the zip is flattened away.
pub fn extract_zip(bytes: &[u8], dest: &Path) -> Result<usize, String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| format!("bad zip: {e}"))?;
    let mut entries: Vec<(PathBuf, bool)> = Vec::new();
    for i in 0..archive.len() {
        let file = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = file.enclosed_name().ok_or("zip contains unsafe paths")?;
        entries.push((name, file.is_dir()));
    }
    // Strip a common single root folder ("my_mod/main.lua" → "main.lua").
    let roots: BTreeSet<_> = entries
        .iter()
        .filter_map(|(p, _)| p.components().next().map(|c| c.as_os_str().to_owned()))
        .collect();
    let strip = roots.len() == 1
        && entries
            .iter()
            .all(|(p, dir)| *dir || p.components().count() > 1)
        && entries.iter().any(|(p, _)| p.components().count() > 1);
    let mut total = 0usize;
    let mut count = 0;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(mut rel) = file.enclosed_name() else {
            return Err("zip contains unsafe paths".into());
        };
        if strip {
            rel = rel.components().skip(1).collect();
        }
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rel);
        if file.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data).map_err(|e| e.to_string())?;
        total += data.len();
        if total > MAX_PACKAGE_BYTES * 4 {
            return Err("zip is too large".into());
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&out, data).map_err(|e| e.to_string())?;
        count += 1;
    }
    Ok(count)
}

/// Decoded RGBA texture.
#[derive(Clone, Debug, PartialEq)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Texture {
    pub fn decode(png: &[u8]) -> Result<Texture, String> {
        let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        if img.width() > MAX_TEXTURE_SIZE
            || img.height() > MAX_TEXTURE_SIZE
            || img.width() == 0
            || img.height() == 0
        {
            return Err(format!(
                "textures must be at most {MAX_TEXTURE_SIZE}x{MAX_TEXTURE_SIZE}"
            ));
        }
        Ok(Texture {
            width: img.width(),
            height: img.height(),
            rgba: img.to_rgba8().into_raw(),
        })
    }

    /// Average sRGB colour, used for icons and as a block's display colour.
    pub fn average_color(&self) -> [f32; 4] {
        let mut sum = [0u64; 4];
        let n = (self.rgba.len() / 4).max(1) as u64;
        for px in self.rgba.chunks_exact(4) {
            for i in 0..4 {
                sum[i] += px[i] as u64;
            }
        }
        sum.map(|s| s as f32 / n as f32 / 255.0)
    }

    pub fn has_transparency(&self) -> bool {
        self.rgba.chunks_exact(4).any(|px| px[3] < 250)
    }
}

/// A short status line per package for the Mods menu.
#[derive(Clone, Debug, PartialEq)]
pub struct PackageStatus {
    pub name: String,
    pub kind: &'static str,
    pub builtin: bool,
    pub enabled: bool,
    pub blocks: usize,
    pub error: Option<String>,
}

/// Result of installing a set of packages.
pub struct Installed {
    pub engine: ModEngine,
    pub recipes: RecipeBook,
    pub textures: Vec<(BlockId, Texture)>,
    pub statuses: Vec<PackageStatus>,
    pub log: Vec<String>,
}

fn block_def(spec: &BlockSpec) -> BlockDef {
    let color = match spec.color.as_deref() {
        Some([r, g, b]) => [*r, *g, *b, 1.0],
        Some([r, g, b, a]) => [*r, *g, *b, *a],
        _ => {
            // A stable pastel derived from the key.
            let h = spec
                .id
                .bytes()
                .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
            [
                0.4 + (h & 0xFF) as f32 / 512.0,
                0.4 + ((h >> 8) & 0xFF) as f32 / 512.0,
                0.4 + ((h >> 16) & 0xFF) as f32 / 512.0,
                1.0,
            ]
        }
    };
    let drop = match spec.drops.as_deref() {
        Some("none") | Some("") => None,
        Some(key) => block::by_key(key),
        // Sentinel resolved to the block's own id by the registry.
        None => Some(BlockId(255)),
    };
    BlockDef {
        key: spec.id.clone(),
        name: spec
            .name
            .clone()
            .unwrap_or_else(|| spec.id.replace('_', " ")),
        solid: spec.solid,
        transparent: spec.transparent || !spec.solid,
        translucent: spec.transparent && color[3] < 1.0,
        hardness: spec.hardness,
        color,
        drop,
        requires_pickaxe: spec.requires_pickaxe,
        light_level: spec.light_level.min(15),
        textured: false,
    }
}

/// Resets custom blocks and installs `packages` (skipping disabled ones)
/// into a fresh Lua engine. Never fails as a whole: per-package problems are
/// reported in the statuses and log.
pub fn install(packages: &[ModPackage], config: &ModConfig) -> Result<Installed, String> {
    let engine = ModEngine::new()?;
    block::reset_custom();
    let mut recipe_pack = RecipePack::default();
    let mut statuses = Vec::new();
    let mut log = Vec::new();
    let mut pending_textures: Vec<(String, String, Vec<u8>)> = Vec::new(); // (block key, path, png)

    for package in packages {
        let enabled = config.is_enabled(&package.name);
        let mut status = PackageStatus {
            name: package.name.clone(),
            kind: package.kind(),
            builtin: package.builtin,
            enabled,
            blocks: 0,
            error: None,
        };
        if !enabled {
            statuses.push(status);
            continue;
        }
        let mut errors = Vec::new();
        let mut specs: Vec<BlockSpec> = Vec::new();
        if let Some(json) = &package.blocks_json {
            match serde_json::from_str::<Vec<BlockSpec>>(json) {
                Ok(list) => specs.extend(list),
                Err(e) => errors.push(format!("blocks.json: {e}")),
            }
        }
        if let Some(json) = &package.recipes_json {
            match serde_json::from_str::<RecipePack>(json) {
                Ok(pack) => {
                    recipe_pack.crafting.extend(pack.crafting);
                    recipe_pack.smelting.extend(pack.smelting);
                }
                Err(e) => errors.push(format!("recipes.json: {e}")),
            }
        }
        // JSON blocks first so scripts can reference them.
        let mut register = |spec: &BlockSpec,
                            errors: &mut Vec<String>,
                            status: &mut PackageStatus| {
            match block::register(block_def(spec)) {
                Ok(_) => {
                    status.blocks += 1;
                    if let Some(path) = &spec.texture_png {
                        match package
                            .textures
                            .iter()
                            .find(|(p, _)| p == path || p.ends_with(&format!("/{path}")))
                        {
                            Some((p, bytes)) => {
                                pending_textures.push((spec.id.clone(), p.clone(), bytes.clone()))
                            }
                            None => errors.push(format!(
                                "{}: texture '{path}' not found in package",
                                spec.id
                            )),
                        }
                    }
                }
                Err(e) => errors.push(format!("block '{}': {e}", spec.id)),
            }
        };
        for spec in &specs {
            register(spec, &mut errors, &mut status);
        }
        for (file, source) in &package.scripts {
            if let Err(e) = engine.load_script(&package.name, file, source) {
                errors.push(e);
            }
            let (blocks, recipes) = engine.take_registrations();
            for (_, spec) in &blocks {
                register(spec, &mut errors, &mut status);
            }
            recipe_pack.crafting.extend(recipes.crafting);
            recipe_pack.smelting.extend(recipes.smelting);
        }
        // Resource-pack style overrides: textures/<block_key>.png.
        for (path, bytes) in &package.textures {
            let stem = Path::new(path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            if block::by_key(stem).is_some()
                && !pending_textures
                    .iter()
                    .any(|(k, p, _)| k == stem && p == path)
            {
                pending_textures.push((stem.to_string(), path.clone(), bytes.clone()));
            }
        }
        if !errors.is_empty() {
            status.error = Some(errors[0].clone());
            log.extend(errors.into_iter().map(|e| format!("{}: {e}", package.name)));
        }
        statuses.push(status);
    }

    let mut textures = Vec::new();
    for (key, path, bytes) in pending_textures {
        let Some(id) = block::by_key(&key) else {
            continue;
        };
        match Texture::decode(&bytes) {
            Ok(texture) => {
                block::set_textured(id, true);
                let mut color = texture.average_color();
                color[3] = if texture.has_transparency() {
                    color[3].min(0.99)
                } else {
                    1.0
                };
                block::set_color(id, color);
                textures.retain(|(b, _)| *b != id);
                textures.push((id, texture));
            }
            Err(e) => log.push(format!("{path}: {e}")),
        }
    }

    let mut recipes = RecipeBook::default();
    log.extend(recipes.add_pack(&recipe_pack));
    log.extend(engine.take_log());
    Ok(Installed {
        engine,
        recipes,
        textures,
        statuses,
        log,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::block::TEST_REGISTRY_LOCK;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustcraft-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn builtin_mods_install_cleanly() {
        let _guard = TEST_REGISTRY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let installed = install(&builtin_packages(), &ModConfig::default()).unwrap();
        assert!(installed.log.is_empty(), "{:?}", installed.log);
        let lucky = block::by_key("lucky_block").expect("lucky block registered");
        assert!(lucky.is_custom() && lucky.light_level() > 0);
        assert_eq!(lucky.drop(), None);
        assert!(installed
            .recipes
            .recipes
            .iter()
            .any(|r| r.output.item == crate::ui::inventory::Item::Block(lucky)));
        assert_eq!(installed.engine.hook_counts(), [1, 0, 1, 2]);
        assert!(installed
            .statuses
            .iter()
            .all(|s| s.enabled && s.error.is_none()));
        block::reset_custom();
    }

    #[test]
    fn disabled_mods_are_skipped() {
        let _guard = TEST_REGISTRY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut config = ModConfig::default();
        assert!(!config.toggle("lucky_block"));
        let installed = install(&builtin_packages(), &config).unwrap();
        assert!(block::by_key("lucky_block").is_none());
        assert_eq!(installed.engine.hook_counts()[0], 0);
        assert!(!installed.statuses[0].enabled);
        assert!(config.toggle("lucky_block"));
        block::reset_custom();
    }

    #[test]
    fn folder_pack_with_json_and_textures() {
        let _guard = TEST_REGISTRY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mods = temp_dir("pack");
        let pack = mods.join("gems");
        std::fs::create_dir_all(pack.join("textures")).unwrap();
        std::fs::write(
            pack.join("blocks.json"),
            r#"[{ "id": "ruby_block", "name": "Ruby Block", "hardness": 2, "texture_png": "textures/ruby.png", "light_level": 3 }]"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("recipes.json"),
            r#"{ "crafting": [ { "ingredients": ["ruby_block"], "output": "planks", "count": 4 } ],
                 "smelting": [ { "input": "ruby_block", "output": "glass" } ] }"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("textures/ruby.png"),
            png(16, 16, [200, 20, 40, 255]),
        )
        .unwrap();
        std::fs::write(
            pack.join("textures/dirt.png"),
            png(16, 16, [10, 200, 10, 255]),
        )
        .unwrap();
        std::fs::write(
            pack.join("main.lua"),
            "register_block({ id = 'gem_lamp', light_level = 15 })",
        )
        .unwrap();
        std::fs::write(mods.join("hello.lua"), "print('hello')").unwrap();
        std::fs::write(mods.join("notes.txt"), "ignored").unwrap();

        let (packages, errors) = scan_dir(&mods);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            packages.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["gems", "hello"]
        );
        assert_eq!(packages[0].kind(), "Lua mod");

        let installed = install(&packages, &ModConfig::default()).unwrap();
        let ruby = block::by_key("ruby_block").unwrap();
        assert!(block::by_key("gem_lamp").is_some());
        assert!(ruby.has_own_material());
        assert!(
            BlockId::Dirt.has_own_material(),
            "resource pack re-textures dirt"
        );
        let color = ruby.color();
        assert!(
            color[0] > 0.7 && color[1] < 0.2,
            "texture average colour: {color:?}"
        );
        assert_eq!(installed.textures.len(), 2);
        assert_eq!(installed.recipes.smelting.len(), 3);
        assert!(
            installed.log.iter().any(|l| l.contains("hello")),
            "{:?}",
            installed.log
        );
        assert_eq!(installed.statuses[0].blocks, 2);
        block::reset_custom();
        std::fs::remove_dir_all(mods).unwrap();
    }

    #[test]
    fn broken_packages_report_errors_without_failing() {
        let _guard = TEST_REGISTRY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let bad = ModPackage {
            name: "bad".into(),
            scripts: vec![("main.lua".into(), "error('boom')".into())],
            blocks_json: Some("{ not json".into()),
            ..Default::default()
        };
        let installed = install(&[bad], &ModConfig::default()).unwrap();
        assert!(installed.statuses[0].error.is_some());
        assert_eq!(installed.log.len(), 2, "{:?}", installed.log);
        block::reset_custom();
    }

    #[test]
    fn config_roundtrip_and_discover_override() {
        let dir = temp_dir("config");
        let mut config = ModConfig::default();
        config.toggle("double_jump");
        config.save(&dir).unwrap();
        assert_eq!(ModConfig::load(&dir), config);
        std::fs::write(dir.join("double_jump.lua"), "-- my version").unwrap();
        let (all, _) = discover(Some(&dir));
        let dj: Vec<_> = all.iter().filter(|p| p.name == "double_jump").collect();
        assert_eq!(dj.len(), 1);
        assert!(!dj[0].builtin, "disk copy replaces the built-in");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                w.start_file(*name, opts).unwrap();
                std::io::Write::write_all(&mut w, data).unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn import_files_and_zips() {
        let dir = temp_dir("import");
        let mods = dir.join("mods");
        let src = dir.join("incoming");
        std::fs::create_dir_all(&src).unwrap();

        std::fs::write(src.join("My Mod.lua"), "print('x')").unwrap();
        assert!(import_file(&src.join("My Mod.lua"), &mods)
            .unwrap()
            .contains("my_mod"));
        assert!(mods.join("my_mod.lua").is_file());

        std::fs::write(src.join("Stone.PNG"), png(8, 8, [1, 2, 3, 255])).unwrap();
        import_file(&src.join("Stone.PNG"), &mods).unwrap();
        assert!(mods.join("imported/textures/stone.png").is_file());

        let zip = make_zip(&[
            ("cool_mod/main.lua", b"print(1)"),
            ("cool_mod/textures/a.png", b"png"),
        ]);
        std::fs::write(src.join("cool_mod.zip"), zip).unwrap();
        assert!(import_file(&src.join("cool_mod.zip"), &mods)
            .unwrap()
            .contains("2 files"));
        assert!(
            mods.join("cool_mod/main.lua").is_file(),
            "single root folder is flattened"
        );
        assert!(mods.join("cool_mod/textures/a.png").is_file());

        assert!(import_file(&src.join("My Mod.lua").with_extension("exe"), &mods).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn zip_slip_is_rejected() {
        let dir = temp_dir("zipslip");
        let evil = make_zip(&[("../../evil.lua", b"print(1)")]);
        assert!(extract_zip(&evil, &dir.join("x")).is_err());
        assert!(!dir.join("evil.lua").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn texture_limits() {
        assert!(Texture::decode(&png(512, 16, [0; 4])).is_err());
        assert!(Texture::decode(b"nope").is_err());
        let t = Texture::decode(&png(4, 4, [255, 0, 0, 128])).unwrap();
        assert!(t.has_transparency());
        assert!((t.average_color()[0] - 1.0).abs() < 1e-3);
    }
}
