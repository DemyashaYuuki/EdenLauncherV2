//! On-disk layouts of other launchers.
//!
//! Everything here only reads the file system and returns plain descriptions of the instances it
//! finds; nothing depends on launcher state, so the parsers can be tested on ordinary folders.
//! Supported here: MultiMC-style launchers (Prism, MultiMC, PolyMC), X Minecraft Launcher and
//! `.minecraft`-style folders (the official launcher, Legacy Launcher, TLauncher).

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// Which files of the source folder belong to the instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyScope {
    /// Every file, used when an instance of this launcher is duplicated.
    Everything,
    /// The folder belongs to one instance: copy all of it except logs and launcher files.
    Instance,
    /// `.minecraft` shared by several versions: copy game data only. Launcher accounts, tokens,
    /// libraries and assets stored next to it are never copied.
    Shared { with_mods: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInstance {
    /// Identifier inside the launcher folder, passed back when the import starts.
    pub id: String,
    pub name: String,
    pub game_version: Option<String>,
    /// `fabric`, `quilt`, `forge`, `neoforge`, or `None` for vanilla.
    pub loader: Option<&'static str>,
    pub loader_version: Option<String>,
    pub game_dir: PathBuf,
    pub scope: CopyScope,
    pub icon: Option<PathBuf>,
    pub project_id: Option<String>,
    pub version_id: Option<String>,
}

const SHARED_ENTRIES: &[&str] = &[
    "config",
    "datapacks",
    "defaultconfigs",
    "kubejs",
    "resourcepacks",
    "saves",
    "schematics",
    "screenshots",
    "scripts",
    "shaderpacks",
    "texturepacks",
    "options.txt",
    "optionsof.txt",
    "optionsshaders.txt",
    "servers.dat",
];

const SKIPPED_ENTRIES: &[&str] = &[
    "logs",
    "crash-reports",
    "natives",
    ".mixin.out",
    "instance.json",
    "minecraftinstance.json",
    "profile.json",
    "launcher_profiles.json",
    "launcher_accounts.json",
    "usercache.json",
    "usernamecache.json",
];

const GAME_CONTENT_MARKERS: &[&str] =
    &["mods", "saves", "config", "resourcepacks", "options.txt"];

// ---------------------------------------------------------------------------------------------
// INI and .properties
// ---------------------------------------------------------------------------------------------

/// Reads a Qt settings file (`instance.cfg`, `prismlauncher.cfg`). Sections are ignored except that
/// keys of `[General]` (or of a file without sections) win over the same key elsewhere.
pub fn parse_ini(text: &str) -> HashMap<String, String> {
    let mut values = HashMap::new();
    let mut general = true;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            general = line.eq_ignore_ascii_case("[general]");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_string();
        let value = unescape_qt(value.trim());
        if general {
            values.insert(key, value);
        } else {
            values.entry(key).or_insert(value);
        }
    }
    values
}

/// Undoes QSettings escaping. Non-Latin names and paths are stored as `\x41f\x440...`.
fn unescape_qt(raw: &str) -> String {
    let raw = raw
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(raw);
    let mut output = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(current) = chars.next() {
        if current != '\\' {
            output.push(current);
            continue;
        }
        match chars.next() {
            Some('n') => output.push('\n'),
            Some('t') => output.push('\t'),
            Some('r') => output.push('\r'),
            Some('x') => {
                let mut code = 0u32;
                let mut digits = 0;
                while digits < 6
                    && let Some(digit) =
                        chars.peek().and_then(|c| c.to_digit(16))
                {
                    code = code * 16 + digit;
                    digits += 1;
                    chars.next();
                }
                match char::from_u32(code) {
                    Some(decoded) if digits > 0 => output.push(decoded),
                    _ => output.push('\u{fffd}'),
                }
            }
            Some(other) => output.push(other),
            None => output.push('\\'),
        }
    }
    output
}

/// Reads one key of a Java `.properties` file.
fn java_property(text: &str, wanted: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with(['#', '!']) {
            continue;
        }
        let Some((key, value)) = line.split_once(['=', ':']) else {
            continue;
        };
        if key.trim() != wanted {
            continue;
        }
        let mut output = String::new();
        let mut chars = value.trim_start().chars();
        while let Some(current) = chars.next() {
            if current != '\\' {
                output.push(current);
                continue;
            }
            match chars.next() {
                Some('u') => {
                    let code: String = chars.by_ref().take(4).collect();
                    output.push(
                        u32::from_str_radix(&code, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .unwrap_or('\u{fffd}'),
                    );
                }
                Some('n') => output.push('\n'),
                Some('t') => output.push('\t'),
                Some(other) => output.push(other),
                None => {}
            }
        }
        return Some(output);
    }
    None
}

fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(read_text(path)?.trim_start_matches('\u{feff}')).ok()
}

fn text_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToString::to_string)
}

fn child_folders(path: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default();
    folders.sort();
    folders
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `1.20.1-47.2.0`, `10.13.4.1614-1.7.10` and `47.2.0` all become the bare loader version.
pub fn bare_loader_version(
    version: &str,
    game_version: Option<&str>,
) -> String {
    let parts: Vec<&str> = version
        .split('-')
        .filter(|part| Some(*part) != game_version)
        .collect();
    if parts.is_empty() {
        version.to_string()
    } else {
        parts.join("-")
    }
}

// ---------------------------------------------------------------------------------------------
// Prism Launcher, MultiMC, PolyMC
// ---------------------------------------------------------------------------------------------

const MMC_CONFIGS: &[&str] =
    &["prismlauncher.cfg", "multimc.cfg", "polymc.cfg"];

pub fn is_mmc_instance(path: &Path) -> bool {
    path.join("instance.cfg").is_file() && path.join("mmc-pack.json").is_file()
}

fn mmc_config(root: &Path) -> HashMap<String, String> {
    if let Some(text) = MMC_CONFIGS
        .iter()
        .find_map(|name| read_text(&root.join(name)))
    {
        return parse_ini(&text);
    }
    // Forks keep the format but rename the file.
    let Ok(entries) = std::fs::read_dir(root) else {
        return HashMap::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "cfg"))
        .filter_map(|path| read_text(&path))
        .map(|text| parse_ini(&text))
        .find(|config| config.contains_key("InstanceDir"))
        .unwrap_or_default()
}

fn configured_folder(
    root: &Path,
    config: &HashMap<String, String>,
    key: &str,
    default: &str,
) -> PathBuf {
    let configured = config
        .get(key)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(|value| root.join(value));
    match configured {
        Some(path) if path.is_dir() => path,
        _ => root.join(default),
    }
}

pub fn mmc_instances(root: &Path) -> Vec<SourceInstance> {
    let config = mmc_config(root);
    let instances =
        configured_folder(root, &config, "InstanceDir", "instances");
    let icons = configured_folder(root, &config, "IconsDir", "icons");
    child_folders(&instances)
        .iter()
        .filter_map(|path| mmc_instance(path, &icons))
        .collect()
}

fn mmc_instance(path: &Path, icons: &Path) -> Option<SourceInstance> {
    if !is_mmc_instance(path) {
        return None;
    }
    let config = parse_ini(&read_text(&path.join("instance.cfg"))?);
    let pack = read_json(&path.join("mmc-pack.json"))?;
    let mut game_version = None;
    let mut loader = None;
    for component in pack.get("components")?.as_array()? {
        if component.get("disabled").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let version = text_field(component, "version")
            .or_else(|| text_field(component, "cachedVersion"));
        match component.get("uid").and_then(Value::as_str) {
            Some("net.minecraft") => game_version = version,
            Some("net.fabricmc.fabric-loader") => {
                loader = Some(("fabric", version))
            }
            Some("org.quiltmc.quilt-loader") => {
                loader = Some(("quilt", version))
            }
            Some("net.minecraftforge") => loader = Some(("forge", version)),
            Some("net.neoforged") => loader = Some(("neoforge", version)),
            _ => {}
        }
    }
    let game_dir = ["minecraft", ".minecraft"]
        .iter()
        .map(|name| path.join(name))
        .find(|path| path.is_dir())
        .unwrap_or_else(|| path.join("minecraft"));
    let id = file_name(path);
    let modrinth_pack = config.get("ManagedPack").map(String::as_str)
        == Some("true")
        && config.get("ManagedPackType").map(String::as_str)
            == Some("modrinth");
    let managed = |key: &str| {
        modrinth_pack
            .then(|| config.get(key).cloned())
            .flatten()
            .filter(|value| !value.is_empty())
    };
    Some(SourceInstance {
        name: config
            .get("name")
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| id.clone()),
        icon: config.get("iconKey").and_then(|key| find_icon(icons, key)),
        project_id: managed("ManagedPackID"),
        version_id: managed("ManagedPackVersionID"),
        loader: loader.as_ref().map(|(name, _)| *name),
        loader_version: loader.and_then(|(_, version)| version).map(
            |version| bare_loader_version(&version, game_version.as_deref()),
        ),
        game_version,
        game_dir,
        scope: CopyScope::Instance,
        id,
    })
}

/// Icon keys are stored without an extension; built-in icons have no file at all.
fn find_icon(icons: &Path, key: &str) -> Option<PathBuf> {
    if key.is_empty() || key.contains(['/', '\\']) {
        return None;
    }
    ["", ".png", ".jpg", ".jpeg", ".webp", ".gif"]
        .iter()
        .map(|extension| icons.join(format!("{key}{extension}")))
        .find(|path| {
            path.is_file() && path.extension().is_none_or(|ext| ext != "svg")
        })
}

// ---------------------------------------------------------------------------------------------
// X Minecraft Launcher
// ---------------------------------------------------------------------------------------------

/// XMCL keeps settings in one folder and, in a file called `root`, the path of the game data.
pub fn xmcl_data_root(app_data: &Path) -> PathBuf {
    read_text(&app_data.join("root"))
        .map(|text| PathBuf::from(text.trim()))
        .filter(|path| path.is_absolute() && path.is_dir())
        .unwrap_or_else(|| app_data.to_path_buf())
}

pub fn xmcl_instances(app_data: &Path) -> Vec<SourceInstance> {
    let root = xmcl_data_root(app_data);
    let managed = root.join("instances");
    let mut found: Vec<SourceInstance> = child_folders(&managed)
        .iter()
        .filter_map(|path| xmcl_instance(path, file_name(path)))
        .collect();
    // Instances may also be registered from arbitrary folders.
    let registry = read_json(&app_data.join("instances.json"))
        .or_else(|| read_json(&root.join("instances.json")));
    if let Some(list) = registry
        .as_ref()
        .and_then(|registry| registry.get("instances"))
        .and_then(Value::as_array)
    {
        for path in list.iter().filter_map(Value::as_str).map(Path::new) {
            if path.is_absolute() && path.parent() != Some(managed.as_path()) {
                found.extend(xmcl_instance(
                    path,
                    path.to_string_lossy().into_owned(),
                ));
            }
        }
    }
    found
}

pub fn xmcl_instance(path: &Path, id: String) -> Option<SourceInstance> {
    let data = read_json(&path.join("instance.json"))?;
    let runtime = data.get("runtime")?;
    if data.get("edition").and_then(Value::as_str) == Some("bedrock") {
        return None;
    }
    let game_version = Some(text_field(runtime, "minecraft")?);
    let loader = [
        ("neoForged", "neoforge"),
        ("forge", "forge"),
        ("fabricLoader", "fabric"),
        ("quiltLoader", "quilt"),
    ]
    .iter()
    .find_map(|(key, name)| {
        text_field(runtime, key).map(|version| (*name, version))
    });
    let upstream = data.get("upstream").filter(|upstream| {
        upstream.get("type").and_then(Value::as_str) == Some("modrinth-modpack")
    });
    Some(SourceInstance {
        name: text_field(&data, "name").unwrap_or_else(|| file_name(path)),
        icon: text_field(&data, "icon")
            .map(PathBuf::from)
            .filter(|icon| icon.is_absolute() && icon.is_file()),
        project_id: upstream.and_then(|value| text_field(value, "projectId")),
        version_id: upstream.and_then(|value| text_field(value, "versionId")),
        loader: loader.as_ref().map(|(name, _)| *name),
        loader_version: loader.map(|(_, version)| {
            bare_loader_version(&version, game_version.as_deref())
        }),
        game_version,
        game_dir: path.to_path_buf(),
        scope: CopyScope::Instance,
        id,
    })
}

// ---------------------------------------------------------------------------------------------
// .minecraft: official launcher, Legacy Launcher, TLauncher
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ResolvedVersion {
    pub game_version: Option<String>,
    pub loader: Option<&'static str>,
    pub loader_version: Option<String>,
    family: Option<String>,
    parent: Option<String>,
}

/// Finds the Minecraft and loader versions behind `versions/<id>/<id>.json`.
pub fn resolve_version(versions: &Path, id: &str) -> Option<ResolvedVersion> {
    let mut result = ResolvedVersion::default();
    let mut chain = Vec::new();
    let mut next = Some(id.to_string());
    while let Some(current) = next.take() {
        // `current` may come from a JSON file, so it must stay a single folder name.
        if chain.len() > 8
            || !is_plain_name(&current)
            || chain.iter().any(|(seen, _)| *seen == current)
        {
            break;
        }
        let Some(json) =
            read_json(&versions.join(&current).join(format!("{current}.json")))
        else {
            // The parent is not downloaded, but its name is still the game version.
            if !chain.is_empty() {
                result.game_version = extract_game_version(&current);
            }
            break;
        };
        next = text_field(&json, "inheritsFrom");
        chain.push((current, json));
    }
    let (_, first) = chain.first()?;
    result.family = text_field(first, "family");
    result.parent = text_field(first, "inheritsFrom");

    for (_, json) in &chain {
        let arguments = game_arguments(json);
        let argument = |name: &str| {
            arguments
                .iter()
                .position(|value| value == name)
                .and_then(|index| arguments.get(index + 1))
                .cloned()
        };
        if let Some(version) = argument("--fml.mcVersion") {
            result.game_version.get_or_insert(version);
        }
        if result.loader.is_none() {
            if let Some(version) = argument("--fml.neoForgeVersion") {
                result.loader = Some("neoforge");
                result.loader_version = Some(version);
            } else if let Some(version) = argument("--fml.forgeVersion") {
                result.loader = Some("forge");
                result.loader_version = Some(version);
            }
        }
        for library in json
            .get("libraries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|library| library.get("name").and_then(Value::as_str))
        {
            let mut parts = library.split(':');
            let (Some(group), Some(artifact), Some(version)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let loader = match (group, artifact) {
                ("net.fabricmc", "fabric-loader") => "fabric",
                ("org.quiltmc", "quilt-loader") => "quilt",
                ("net.neoforged", "neoforge" | "forge") => "neoforge",
                (
                    "net.minecraftforge",
                    "forge" | "fmlloader" | "minecraftforge",
                ) => "forge",
                ("net.fabricmc" | "org.quiltmc", "intermediary" | "hashed") => {
                    result.game_version.get_or_insert(version.to_string());
                    continue;
                }
                _ => continue,
            };
            // Quilt profiles may also list fabric-loader compatibility entries.
            if result.loader.is_none()
                || (loader == "quilt" && result.loader == Some("fabric"))
            {
                result.loader = Some(loader);
                result.loader_version = Some(version.to_string());
            }
        }
    }

    if result.game_version.is_none() {
        let (last_id, last) = chain.last()?;
        result.game_version = if chain.len() > 1 {
            Some(last_id.clone())
        } else {
            // Legacy Launcher and TLauncher merge the parent into one file and keep it in `jar`.
            text_field(last, "jar")
                .or_else(|| text_field(last, "clientVersion"))
                .or_else(|| {
                    (result.loader.is_none()
                        && text_field(last, "assets").is_some())
                    .then(|| text_field(last, "id"))
                    .flatten()
                    .filter(|id| is_release_name(id) || !id.contains(' '))
                })
                .or_else(|| extract_game_version(id))
        };
        if result.game_version.as_deref().is_some_and(|version| {
            result.loader.is_some() && !is_release_name(version)
        }) {
            result.game_version = result
                .game_version
                .as_deref()
                .and_then(extract_game_version)
                .or(result.game_version);
        }
    }
    result.loader_version = result.loader_version.map(|version| {
        bare_loader_version(&version, result.game_version.as_deref())
    });
    Some(result)
}

fn game_arguments(json: &Value) -> Vec<String> {
    let mut arguments: Vec<String> = json
        .pointer("/arguments/game")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(ToString::to_string)
        .collect();
    if let Some(legacy) = json.get("minecraftArguments").and_then(Value::as_str)
    {
        arguments.extend(legacy.split_whitespace().map(ToString::to_string));
    }
    arguments
}

fn is_release_name(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    (2..=3).contains(&parts.len())
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 2
                && part.chars().all(|c| c.is_ascii_digit())
        })
}

/// Takes the Minecraft version out of names such as `fabric-loader-0.16.5-1.21.1`.
fn extract_game_version(name: &str) -> Option<String> {
    if is_release_name(name) {
        return Some(name.to_string());
    }
    let releases: Vec<&str> = name
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|part| is_release_name(part))
        .collect();
    // Loader versions start with 0; Minecraft is 1.x or, since 2026, the year.
    releases
        .iter()
        .rev()
        .find(|part| part.starts_with("1."))
        .or_else(|| releases.iter().rev().find(|part| !part.starts_with('0')))
        .map(|part| part.to_string())
}

fn is_plain_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none()
}

/// The folder a version runs in: Legacy Launcher separates versions into `home/<version>` or
/// `home/<family>`, TLauncher modpacks live right in `versions/<id>`.
fn version_game_dir(
    root: &Path,
    id: &str,
    version: &ResolvedVersion,
) -> PathBuf {
    let home = root.join("home");
    let short = version.game_version.as_deref().map(|version| {
        version.split('.').take(2).collect::<Vec<_>>().join(".")
    });
    let computed_family = short.map(|short| match version.loader {
        Some("fabric") => format!("Fabric-{short}"),
        Some("quilt") => format!("Quilt-{short}"),
        Some("forge") => format!("Forge-{short}"),
        Some("neoforge") => format!("NeoForge-{short}"),
        _ => short,
    });
    [
        Some(id.to_string()),
        version.family.clone(),
        computed_family,
    ]
    .into_iter()
    .flatten()
    .filter(|name| is_plain_name(name))
    .map(|name| home.join(name))
    .chain(Some(root.join("versions").join(id)).filter(|own| {
        GAME_CONTENT_MARKERS
            .iter()
            .any(|name| own.join(name).exists())
    }))
    .find(|path| path.is_dir())
    .unwrap_or_else(|| root.to_path_buf())
}

pub fn dotminecraft_instances(root: &Path) -> Vec<SourceInstance> {
    let versions = root.join("versions");
    let profiles = read_json(&root.join("launcher_profiles.json"))
        .and_then(|json| {
            json.get("profiles").and_then(Value::as_object).cloned()
        })
        .unwrap_or_default();
    let installed: Vec<(String, ResolvedVersion)> = child_folders(&versions)
        .iter()
        .map(|path| file_name(path))
        .filter_map(|id| {
            resolve_version(&versions, &id).map(|version| (id, version))
        })
        .collect();
    let parents: HashSet<String> = installed
        .iter()
        .filter_map(|(_, version)| version.parent.clone())
        .collect();

    let mut found = Vec::new();
    for (id, version) in &installed {
        let game_dir = version_game_dir(root, id, version);
        let shared = game_dir == root;
        // A plain version that only serves as a base, or that the launcher already describes as a
        // profile, would just be another copy of the same shared folder.
        if shared
            && version.loader.is_none()
            && (parents.contains(id) || !profiles.is_empty())
        {
            continue;
        }
        if version.game_version.is_none() {
            continue;
        }
        found.push(dotminecraft_entry(
            format!("version:{id}"),
            id.clone(),
            version,
            game_dir,
            shared,
        ));
    }

    let latest = read_json(&versions.join("version_manifest_v2.json"))
        .and_then(|manifest| manifest.get("latest").cloned());
    let mut entries: Vec<_> = profiles.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    for (key, profile) in entries {
        let Some(requested) = text_field(profile, "lastVersionId") else {
            continue;
        };
        let version_id = match requested.as_str() {
            "latest-release" => latest
                .as_ref()
                .and_then(|latest| text_field(latest, "release")),
            "latest-snapshot" => latest
                .as_ref()
                .and_then(|latest| text_field(latest, "snapshot"))
                .filter(|id| versions.join(id).is_dir()),
            _ => Some(requested.clone()),
        };
        let Some(version_id) = version_id else {
            continue;
        };
        let game_dir = text_field(profile, "gameDir")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())
            .unwrap_or_else(|| root.to_path_buf());
        let shared = game_dir == root;
        let name = text_field(profile, "name");
        // Loader installers register a profile for the version they add.
        let version_entry = format!("version:{version_id}");
        if let Some(existing) =
            found.iter_mut().find(|entry: &&mut SourceInstance| {
                entry.id == version_entry
                    && (shared || entry.game_dir == game_dir)
            })
        {
            if let Some(name) = name {
                existing.name = name;
            }
            continue;
        }
        let version = resolve_version(&versions, &version_id).or_else(|| {
            is_release_name(&version_id).then(|| ResolvedVersion {
                game_version: Some(version_id.clone()),
                ..ResolvedVersion::default()
            })
        });
        let Some(version) =
            version.filter(|version| version.game_version.is_some())
        else {
            continue;
        };
        let name = name.unwrap_or_else(|| format!("Minecraft {version_id}"));
        found.push(dotminecraft_entry(
            format!("profile:{key}"),
            name,
            &version,
            game_dir,
            shared,
        ));
    }
    found
}

fn dotminecraft_entry(
    id: String,
    name: String,
    version: &ResolvedVersion,
    game_dir: PathBuf,
    shared: bool,
) -> SourceInstance {
    SourceInstance {
        id,
        name,
        game_version: version.game_version.clone(),
        loader: version.loader,
        loader_version: version.loader_version.clone(),
        game_dir,
        scope: if shared {
            CopyScope::Shared {
                with_mods: version.loader.is_some(),
            }
        } else {
            CopyScope::Instance
        },
        icon: None,
        project_id: None,
        version_id: None,
    }
}

/// Game folder chosen in Legacy Launcher settings, if the user moved it.
pub fn legacy_configured_folder(tlauncher: &Path) -> Option<PathBuf> {
    let mut folders = vec![(tlauncher.to_path_buf(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                // The game folder itself can be huge and never holds launcher settings.
                if depth < 3 && file_name(&path) != "game" {
                    folders.push((path, depth + 1));
                }
            } else if path.extension().is_some_and(|ext| ext == "properties")
                && let Some(configured) = read_text(&path)
                    .and_then(|text| java_property(&text, "minecraft.gamedir"))
                    .map(PathBuf::from)
                && configured.is_absolute()
                && configured.join("versions").is_dir()
            {
                return Some(configured);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Files to copy
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: PathBuf,
    pub relative: PathBuf,
    pub size: u64,
}

fn is_skipped(name: &str, game_dir: &Path, scope: CopyScope) -> bool {
    let lower = name.to_lowercase();
    match scope {
        CopyScope::Everything => false,
        CopyScope::Shared { with_mods } => {
            !(SHARED_ENTRIES.contains(&lower.as_str())
                || (with_mods && lower == "mods"))
        }
        CopyScope::Instance => {
            let folder = file_name(game_dir).to_lowercase();
            SKIPPED_ENTRIES.contains(&lower.as_str())
                || lower.starts_with("hs_err_pid")
                || lower == format!("{folder}.jar")
                || lower == format!("{folder}.json")
        }
    }
}

/// Lists the files to copy. Links are followed once; a link back to a parent folder is ignored.
pub fn collect_files(
    game_dir: &Path,
    scope: CopyScope,
) -> std::io::Result<Vec<SourceFile>> {
    let mut files = Vec::new();
    if game_dir.is_dir() {
        walk(game_dir, game_dir, scope, &mut Vec::new(), &mut files)?;
    }
    Ok(files)
}

fn walk(
    root: &Path,
    folder: &Path,
    scope: CopyScope,
    parents: &mut Vec<PathBuf>,
    files: &mut Vec<SourceFile>,
) -> std::io::Result<()> {
    let real = std::fs::canonicalize(folder)?;
    if parents.contains(&real) {
        return Ok(());
    }
    parents.push(real);
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if folder == root && is_skipped(&file_name(&path), root, scope) {
            continue;
        }
        // A broken link is not a reason to lose the whole instance.
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            walk(root, &path, scope, parents, files)?;
        } else if metadata.is_file() {
            let relative =
                path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            files.push(SourceFile {
                size: metadata.len(),
                relative,
                path,
            });
        }
    }
    parents.pop();
    Ok(())
}

/// Number of enabled and disabled mod files, shown in the list.
pub fn count_mods(instance: &SourceInstance) -> u32 {
    if matches!(instance.scope, CopyScope::Shared { with_mods: false }) {
        return 0;
    }
    std::fs::read_dir(instance.game_dir.join("mods"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            name.ends_with(".jar") || name.ends_with(".jar.disabled")
        })
        .count() as u32
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
