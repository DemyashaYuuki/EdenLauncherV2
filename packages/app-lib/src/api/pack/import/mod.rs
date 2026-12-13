use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use futures::{StreamExt, TryStreamExt, stream};
use io::IOError;
use serde::{Deserialize, Serialize};

use crate::{
    install::{
        InstallPhaseDetails, InstallPhaseId, InstallProgress,
        InstallProgressReporter, InstallProgressSecondary,
    },
    pack::install_from::{self, CreatePackDescription, PackDependency},
    state::ModLoader,
    util::{
        fetch::{self, IoSemaphore},
        io,
    },
};

use layout::{CopyScope, SourceInstance};

pub mod atlauncher;
pub mod curseforge;
pub mod gdlauncher;
pub mod layout;
pub mod modrinth;

const CONCURRENT_COPIES: usize = 8;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ImportLauncherType {
    MultiMC,
    PrismLauncher,
    XMCL,
    LegacyLauncher,
    ModrinthApp,
    /// `.minecraft` of the official launcher or TLauncher.
    Minecraft,
    ATLauncher,
    GDLauncher,
    Curseforge,
    #[serde(other)]
    Unknown,
}

impl ImportLauncherType {
    /// Launchers looked for on this computer, in the order they are shown.
    const DETECTED: [Self; 9] = [
        Self::PrismLauncher,
        Self::XMCL,
        Self::LegacyLauncher,
        Self::ModrinthApp,
        Self::Minecraft,
        Self::Curseforge,
        Self::MultiMC,
        Self::ATLauncher,
        Self::GDLauncher,
    ];
}

impl fmt::Display for ImportLauncherType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MultiMC => "MultiMC",
            Self::PrismLauncher => "Prism Launcher",
            Self::XMCL => "XMCL",
            Self::LegacyLauncher => "Legacy Launcher",
            Self::ModrinthApp => "Modrinth App",
            Self::Minecraft => "Minecraft / TLauncher",
            Self::ATLauncher => "ATLauncher",
            Self::GDLauncher => "GDLauncher",
            Self::Curseforge => "CurseForge",
            Self::Unknown => "Unknown",
        })
    }
}

/// One entry of the import list.
#[derive(Debug, Clone, Serialize)]
pub struct ImportableInstance {
    pub id: String,
    pub name: String,
    pub game_version: Option<String>,
    pub loader: Option<String>,
    pub loader_version: Option<String>,
    pub mod_count: Option<u32>,
    /// The version runs in a `.minecraft` folder shared with other versions.
    pub shared_folder: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetectedLauncher {
    pub launcher_type: ImportLauncherType,
    pub name: String,
    /// `None` when the launcher is not installed in a known place.
    pub path: Option<PathBuf>,
    pub instances: Vec<ImportableInstance>,
    pub error: Option<String>,
}

impl From<SourceInstance> for ImportableInstance {
    fn from(source: SourceInstance) -> Self {
        Self {
            mod_count: Some(layout::count_mods(&source)),
            shared_folder: matches!(source.scope, CopyScope::Shared { .. }),
            id: source.id,
            name: source.name,
            game_version: source.game_version,
            loader: source.loader.map(ToString::to_string),
            loader_version: source.loader_version,
        }
    }
}

/// Instances of launchers described by [`layout`] and [`modrinth`]; `None` for the launchers that
/// have their own importer.
async fn source_instances(
    launcher_type: ImportLauncherType,
    base_path: &Path,
) -> crate::Result<Option<Vec<SourceInstance>>> {
    let read: fn(&Path) -> Vec<SourceInstance> = match launcher_type {
        ImportLauncherType::ModrinthApp => {
            return modrinth::instances(base_path).await.map(Some);
        }
        ImportLauncherType::MultiMC | ImportLauncherType::PrismLauncher => {
            layout::mmc_instances
        }
        ImportLauncherType::XMCL => layout::xmcl_instances,
        ImportLauncherType::LegacyLauncher | ImportLauncherType::Minecraft => {
            layout::dotminecraft_instances
        }
        ImportLauncherType::ATLauncher
        | ImportLauncherType::GDLauncher
        | ImportLauncherType::Curseforge
        | ImportLauncherType::Unknown => return Ok(None),
    };
    let base_path = base_path.to_path_buf();
    Ok(Some(
        tokio::task::spawn_blocking(move || read(&base_path)).await?,
    ))
}

async fn find_source_instance(
    launcher_type: ImportLauncherType,
    base_path: &Path,
    id: &str,
) -> crate::Result<Option<SourceInstance>> {
    Ok(source_instances(launcher_type, base_path)
        .await?
        .into_iter()
        .flatten()
        .find(|instance| instance.id == id))
}

/// Everything that can be imported from a launcher folder.
pub async fn list_instances(
    launcher_type: ImportLauncherType,
    base_path: &Path,
) -> crate::Result<Vec<ImportableInstance>> {
    if let Some(found) = source_instances(launcher_type, base_path).await? {
        return Ok(tokio::task::spawn_blocking(move || {
            found.into_iter().map(Into::into).collect()
        })
        .await?);
    }
    let subfolder = match launcher_type {
        ImportLauncherType::Curseforge => "Instances",
        ImportLauncherType::ATLauncher | ImportLauncherType::GDLauncher => {
            "instances"
        }
        _ => {
            return Ok(scan_folder(base_path)
                .await?
                .map(|launcher| launcher.instances)
                .unwrap_or_default());
        }
    };
    let folder = base_path.join(subfolder);
    let mut instances = Vec::new();
    let mut entries = io::read_dir(&folder).await?;
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|e| IOError::with_path(e, &folder))?
    {
        let path = entry.path();
        if path.is_dir()
            && is_valid_importable_instance(path, launcher_type).await
        {
            let name = entry.file_name().to_string_lossy().to_string();
            instances.push(ImportableInstance {
                id: name.clone(),
                name,
                game_version: None,
                loader: None,
                loader_version: None,
                mod_count: None,
                shared_folder: false,
            });
        }
    }
    instances.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(instances)
}

pub async fn get_importable_instances(
    launcher_type: ImportLauncherType,
    base_path: PathBuf,
) -> crate::Result<Vec<String>> {
    Ok(list_instances(launcher_type, &base_path)
        .await?
        .into_iter()
        .map(|instance| instance.id)
        .collect())
}

/// Looks for every supported launcher. Launchers that are not installed are returned without a
/// path, so the list can offer to choose the folder by hand.
pub async fn detect_launchers() -> Vec<DetectedLauncher> {
    let mut seen = Vec::new();
    let mut launchers = Vec::new();
    for launcher_type in ImportLauncherType::DETECTED {
        let before = launchers.len();
        for path in default_launcher_paths(launcher_type) {
            let real = dunce::canonicalize(&path).unwrap_or(path.clone());
            if !path.is_dir() || seen.contains(&real) {
                continue;
            }
            let (instances, error) =
                match list_instances(launcher_type, &path).await {
                    Ok(instances) => (instances, None),
                    Err(error) => {
                        tracing::warn!(
                            "Could not read {launcher_type} at {}: {error}",
                            path.display()
                        );
                        (Vec::new(), Some(error.to_string()))
                    }
                };
            if instances.is_empty() && error.is_none() {
                continue;
            }
            seen.push(real);
            launchers.push(DetectedLauncher {
                launcher_type,
                name: launcher_type.to_string(),
                path: Some(path),
                instances,
                error,
            });
        }
        if launchers.len() == before {
            launchers.push(DetectedLauncher {
                launcher_type,
                name: launcher_type.to_string(),
                path: None,
                instances: Vec::new(),
                error: None,
            });
        }
    }
    launchers
}

/// Recognises a folder chosen by the user: the launcher folder, its `instances` folder or a single
/// instance inside it.
pub async fn scan_folder(
    path: &Path,
) -> crate::Result<Option<DetectedLauncher>> {
    let candidates = [
        ImportLauncherType::PrismLauncher,
        ImportLauncherType::XMCL,
        ImportLauncherType::ModrinthApp,
        ImportLauncherType::Minecraft,
        ImportLauncherType::ATLauncher,
        ImportLauncherType::GDLauncher,
        ImportLauncherType::Curseforge,
    ];
    for folder in path.ancestors().take(3) {
        for launcher_type in candidates {
            let Ok(mut instances) =
                Box::pin(list_instances(launcher_type, folder)).await
            else {
                continue;
            };
            if folder != path {
                // Going up from one instance must not offer the whole library, and a random parent
                // folder must not be taken for a launcher.
                let chosen = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                let container = ["instances", "profiles", "versions"]
                    .contains(&chosen.to_lowercase().as_str());
                if !container {
                    instances.retain(|instance| {
                        instance.id == chosen
                            || instance.id == format!("version:{chosen}")
                    });
                }
            }
            if !instances.is_empty() {
                // Both are `.minecraft` folders; Legacy Launcher keeps its own in `.tlauncher`.
                let launcher_type = if launcher_type
                    == ImportLauncherType::Minecraft
                    && folder.iter().any(|part| part == ".tlauncher")
                {
                    ImportLauncherType::LegacyLauncher
                } else {
                    launcher_type
                };
                return Ok(Some(DetectedLauncher {
                    launcher_type,
                    name: launcher_type.to_string(),
                    path: Some(folder.to_path_buf()),
                    instances,
                    error: None,
                }));
            }
        }
    }
    Ok(None)
}

/// Name and game version shown while the import waits in the queue.
pub(crate) async fn describe(
    launcher_type: ImportLauncherType,
    base_path: &Path,
    id: &str,
) -> (String, Option<String>) {
    match find_source_instance(launcher_type, base_path, id).await {
        Ok(Some(source)) => (source.name, source.game_version),
        _ => (id.to_string(), None),
    }
}

pub(crate) async fn import_instance_with_reporter(
    instance_id: &str,
    launcher_type: ImportLauncherType,
    base_path: PathBuf,
    instance_folder: String,
    reporter: InstallProgressReporter,
) -> crate::Result<()> {
    tracing::info!("Importing {instance_folder} from {launcher_type}");
    let details = InstallPhaseDetails::Import {
        launcher_type,
        instance_folder: instance_folder.clone(),
    };
    let result = match launcher_type {
        ImportLauncherType::ATLauncher => {
            atlauncher::import_atlauncher(
                base_path,
                instance_folder,
                instance_id,
                reporter,
                details,
            )
            .await
        }
        ImportLauncherType::GDLauncher => {
            gdlauncher::import_gdlauncher(
                base_path.join("instances").join(instance_folder),
                instance_id,
                reporter,
                details,
            )
            .await
        }
        ImportLauncherType::Curseforge => {
            curseforge::import_curseforge(
                base_path.join("Instances").join(instance_folder),
                instance_id,
                reporter,
                details,
            )
            .await
        }
        ImportLauncherType::Unknown => Err(input_error(
            "Не удалось определить, какому лаунчеру принадлежит эта папка.",
        )),
        _ => {
            import_source_instance(
                instance_id,
                launcher_type,
                &base_path,
                &instance_folder,
                reporter,
                details,
            )
            .await
        }
    };

    if let Err(error) = result {
        tracing::warn!("Import failed: {error:?}");
        let _ = crate::api::instance::remove(instance_id).await;
        return Err(error);
    }
    Ok(())
}

fn input_error(message: impl Into<String>) -> crate::Error {
    crate::ErrorKind::InputError(message.into()).into()
}

async fn import_source_instance(
    instance_id: &str,
    launcher_type: ImportLauncherType,
    base_path: &Path,
    id: &str,
    reporter: InstallProgressReporter,
    details: InstallPhaseDetails,
) -> crate::Result<()> {
    let source = find_source_instance(launcher_type, base_path, id)
        .await?
        .ok_or_else(|| {
            input_error(format!(
                "Сборка «{id}» больше не найдена в {launcher_type}. Обновите список и попробуйте снова."
            ))
        })?;
    let game_version = source.game_version.clone().ok_or_else(|| {
        input_error(format!(
            "Не удалось определить версию Minecraft у сборки «{}».",
            source.name
        ))
    })?;

    let mut dependencies =
        HashMap::from([(PackDependency::Minecraft, game_version.clone())]);
    if let Some(loader) = source.loader {
        let (dependency, mod_loader) = match loader {
            "fabric" => (PackDependency::FabricLoader, ModLoader::Fabric),
            "quilt" => (PackDependency::QuiltLoader, ModLoader::Quilt),
            "neoforge" => (PackDependency::NeoForge, ModLoader::NeoForge),
            _ => (PackDependency::Forge, ModLoader::Forge),
        };
        let version = resolve_loader_version(
            &game_version,
            mod_loader,
            source.loader_version.as_deref(),
        )
        .await?
        .ok_or_else(|| {
            input_error(format!(
                "Для Minecraft {game_version} не найден загрузчик {loader}."
            ))
        })?;
        dependencies.insert(dependency, version);
    }

    // A missing or unusual icon is not worth failing the import.
    let icon = match source.icon.clone() {
        Some(path) => recache_icon(path).await.unwrap_or_else(|error| {
            tracing::warn!("Could not import instance icon: {error}");
            None
        }),
        None => None,
    };
    install_from::set_instance_information(
        instance_id.to_string(),
        &CreatePackDescription {
            icon,
            override_title: Some(source.name.clone()),
            project_id: source.project_id.clone(),
            version_id: source.version_id.clone(),
            instance_id: instance_id.to_string(),
            source_filename: None,
        },
        &source.name,
        None,
        &dependencies,
        false,
    )
    .await?;

    let state = crate::State::get().await?;
    copy_files(
        instance_id,
        source.game_dir,
        source.scope,
        &state.io_semaphore,
        &reporter,
        &details,
    )
    .await?;
    install_game(instance_id, reporter).await
}

/// The exact loader version if the metadata knows it, otherwise the stable one for this game.
async fn resolve_loader_version(
    game_version: &str,
    loader: ModLoader,
    version: Option<&str>,
) -> crate::Result<Option<String>> {
    for wanted in version.into_iter().chain(["stable"]) {
        if let Some(found) = crate::launcher::get_loader_version_from_profile(
            game_version,
            loader,
            Some(wanted),
        )
        .await?
        {
            if Some(found.id.as_str()) != version {
                tracing::warn!(
                    "Loader version {version:?} is not available for {game_version}, using {}",
                    found.id
                );
            }
            return Ok(Some(found.id));
        }
    }
    Ok(None)
}

async fn install_game(
    instance_id: &str,
    reporter: InstallProgressReporter,
) -> crate::Result<()> {
    crate::launcher::install_minecraft_for_instance_id_with_reporter(
        instance_id,
        false,
        Some(reporter),
    )
    .await
}

/// First existing default folder of a launcher.
pub fn get_default_launcher_path(
    r#type: ImportLauncherType,
) -> Option<PathBuf> {
    default_launcher_paths(r#type)
        .into_iter()
        .find(|path| path.is_dir())
}

fn default_launcher_paths(r#type: ImportLauncherType) -> Vec<PathBuf> {
    let data = dirs::data_dir();
    let home = dirs::home_dir();
    let in_data = |names: &[&str]| -> Vec<PathBuf> {
        data.iter()
            .flat_map(|data| names.iter().map(|name| data.join(name)))
            .collect()
    };
    let in_home = |names: &[&str]| -> Vec<PathBuf> {
        home.iter()
            .flat_map(|home| names.iter().map(|name| home.join(name)))
            .collect()
    };
    match r#type {
        ImportLauncherType::PrismLauncher => [
            in_data(&["PrismLauncher", "PolyMC"]),
            in_home(&[
                "scoop/persist/prismlauncher",
                ".var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher",
            ]),
        ]
        .concat(),
        ImportLauncherType::XMCL => {
            // Linux keeps Electron settings in ~/.config.
            let mut paths = in_data(&["xmcl"]);
            paths.extend(dirs::config_dir().map(|path| path.join("xmcl")));
            paths.extend(in_home(&[".minecraftx"]));
            paths
        }
        ImportLauncherType::LegacyLauncher => {
            let settings =
                [in_data(&[".tlauncher"]), in_home(&[".tlauncher"])].concat();
            let mut paths: Vec<PathBuf> = settings
                .iter()
                .filter_map(|path| layout::legacy_configured_folder(path))
                .collect();
            paths.extend(
                settings
                    .iter()
                    .map(|path| path.join("legacy/Minecraft/game")),
            );
            paths
        }
        ImportLauncherType::ModrinthApp => {
            in_data(&["ModrinthApp", "com.modrinth.theseus", "AstralRinthApp"])
        }
        ImportLauncherType::Minecraft => {
            #[cfg(target_os = "macos")]
            return in_data(&["minecraft"]);
            #[cfg(not(target_os = "macos"))]
            [in_data(&[".minecraft"]), in_home(&[".minecraft"])].concat()
        }
        ImportLauncherType::ATLauncher => in_data(&["ATLauncher"]),
        ImportLauncherType::GDLauncher => in_data(&["gdlauncher_next"]),
        ImportLauncherType::Curseforge => {
            let mut paths = in_home(&["curseforge/minecraft"]);
            paths.extend(
                dirs::document_dir()
                    .map(|path| path.join("curseforge").join("minecraft")),
            );
            paths
        }
        ImportLauncherType::MultiMC => {
            find_multimc_path().into_iter().collect()
        }
        ImportLauncherType::Unknown => Vec::new(),
    }
}

/// Searches common locations for a MultiMC installation.
/// MultiMC stores data in its own application directory (not a standard data dir)
fn find_multimc_path() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    // Linux/macOS: ~/.local/share/multimc is the typical location
    if let Some(data_dir) = dirs::data_dir() {
        candidates.push(data_dir.join("multimc"));
        candidates.push(data_dir.join("MultiMC"));
    }

    // Windows: check common extraction locations
    #[cfg(target_os = "windows")]
    {
        if let Some(home) = dirs::home_dir() {
            candidates.push(home.join("MultiMC"));
            candidates.push(home.join("Desktop").join("MultiMC"));
            candidates.push(home.join("Downloads").join("MultiMC"));
        }
        candidates.push(PathBuf::from("C:\\MultiMC"));
        if let Some(program_files) =
            std::env::var_os("ProgramFiles").map(PathBuf::from)
        {
            candidates.push(program_files.join("MultiMC"));
        }
        if let Some(program_files_x86) =
            std::env::var_os("ProgramFiles(x86)").map(PathBuf::from)
        {
            candidates.push(program_files_x86.join("MultiMC"));
        }
    }

    // macOS: MultiMC is a .app bundle with data inside MultiMC.app/Data/
    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from("/Applications/MultiMC.app/Data"));
        if let Some(home) = dirs::home_dir() {
            candidates.push(
                home.join("Applications").join("MultiMC.app").join("Data"),
            );
        }
    }

    candidates
        .into_iter()
        .find(|p| p.join("multimc.cfg").exists())
}

/// Checks if this PathBuf is a valid instance for the given launcher type
#[tracing::instrument]
pub async fn is_valid_importable_instance(
    instance_path: PathBuf,
    r#type: ImportLauncherType,
) -> bool {
    match r#type {
        ImportLauncherType::MultiMC | ImportLauncherType::PrismLauncher => {
            layout::is_mmc_instance(&instance_path)
        }
        ImportLauncherType::XMCL => {
            layout::xmcl_instance(&instance_path, String::new()).is_some()
        }
        ImportLauncherType::ATLauncher => {
            atlauncher::is_valid_atlauncher(instance_path).await
        }
        ImportLauncherType::GDLauncher => {
            gdlauncher::is_valid_gdlauncher(instance_path).await
        }
        ImportLauncherType::Curseforge => {
            curseforge::is_valid_curseforge(instance_path).await
        }
        ImportLauncherType::LegacyLauncher
        | ImportLauncherType::ModrinthApp
        | ImportLauncherType::Minecraft
        | ImportLauncherType::Unknown => false,
    }
}

/// Caches an image file in the filesystem into the cache directory, and returns the path to the cached file.

#[tracing::instrument]
pub async fn recache_icon(
    icon_path: PathBuf,
) -> crate::Result<Option<PathBuf>> {
    let state = crate::State::get().await?;

    if tokio::fs::try_exists(&icon_path).await.unwrap_or(false) {
        Ok(Some(
            crate::api::instance::cache_icon_from_path(&icon_path, &state)
                .await?,
        ))
    } else {
        // could not find icon (for instance, prism default icon, etc)
        Ok(None)
    }
}

/// Copies a whole instance folder; used to duplicate instances.
pub(crate) async fn copy_dotminecraft_with_reporter(
    instance_id: &str,
    dotminecraft: PathBuf,
    io_semaphore: &IoSemaphore,
    reporter: InstallProgressReporter,
    details: InstallPhaseDetails,
) -> crate::Result<()> {
    copy_files(
        instance_id,
        dotminecraft,
        CopyScope::Everything,
        io_semaphore,
        &reporter,
        &details,
    )
    .await
}

/// Copies game files and reports progress in files and, as the secondary value, in bytes.
async fn copy_files(
    instance_id: &str,
    game_dir: PathBuf,
    scope: CopyScope,
    io_semaphore: &IoSemaphore,
    reporter: &InstallProgressReporter,
    details: &InstallPhaseDetails,
) -> crate::Result<()> {
    let instance_path =
        crate::api::instance::get_full_path(instance_id).await?;
    let source = game_dir.clone();
    let files = tokio::task::spawn_blocking(move || {
        layout::collect_files(&source, scope)
    })
    .await?
    .map_err(|error| IOError::with_path(error, &game_dir))?;
    let total_files = files.len() as u64;
    let total_bytes: u64 = files.iter().map(|file| file.size).sum();
    check_free_space(&instance_path, total_bytes).await?;

    let copied_files = AtomicU64::new(0);
    let copied_bytes = AtomicU64::new(0);
    let (copied_files, copied_bytes) = (&copied_files, &copied_bytes);
    let instance_path = &instance_path;
    stream::iter(files)
        .map(Ok::<_, crate::Error>)
        .try_for_each_concurrent(CONCURRENT_COPIES, |file| async move {
            fetch::copy(
                &file.path,
                instance_path.join(&file.relative),
                io_semaphore,
            )
            .await?;
            let current = copied_files.fetch_add(1, Ordering::Relaxed) + 1;
            let bytes = copied_bytes.fetch_add(file.size, Ordering::Relaxed)
                + file.size;
            reporter
                .update(
                    InstallPhaseId::PreparingInstance,
                    Some(InstallProgress {
                        current,
                        total: total_files,
                        secondary: Some(InstallProgressSecondary {
                            current: bytes,
                            total: total_bytes,
                        }),
                    }),
                    details.clone(),
                )
                .await
        })
        .await
}

async fn check_free_space(folder: &Path, needed: u64) -> crate::Result<()> {
    const RESERVE: u64 = 512 * 1024 * 1024;
    let folder = folder.to_path_buf();
    let available = tokio::task::spawn_blocking(move || {
        let folder = folder
            .ancestors()
            .find_map(|path| dunce::canonicalize(path).ok())?;
        sysinfo::Disks::new_with_refreshed_list()
            .iter()
            .filter(|disk| folder.starts_with(disk.mount_point()))
            .max_by_key(|disk| disk.mount_point().as_os_str().len())
            .map(|disk| disk.available_space())
    })
    .await?;
    if let Some(available) = available
        && available < needed.saturating_add(RESERVE)
    {
        let megabytes = |bytes: u64| bytes / (1024 * 1024);
        return Err(input_error(format!(
            "Недостаточно места на диске: нужно около {} МБ, свободно {} МБ.",
            megabytes(needed.saturating_add(RESERVE)),
            megabytes(available)
        )));
    }
    Ok(())
}

pub(crate) async fn finish_import(
    instance_id: &str,
    dotminecraft: PathBuf,
    io_semaphore: &IoSemaphore,
    reporter: InstallProgressReporter,
    details: InstallPhaseDetails,
) -> crate::Result<()> {
    copy_files(
        instance_id,
        dotminecraft,
        CopyScope::Instance,
        io_semaphore,
        &reporter,
        &details,
    )
    .await?;
    install_game(instance_id, reporter).await
}

/// Recursively get a list of all subfiles in src
/// uses async recursion

#[async_recursion::async_recursion]
#[tracing::instrument]
pub async fn get_all_subfiles(
    src: &Path,
    include_empty_dirs: bool,
) -> crate::Result<Vec<PathBuf>> {
    if !src.is_dir() {
        return Ok(vec![src.to_path_buf()]);
    }

    let mut files = Vec::new();
    let mut dir = io::read_dir(&src).await?;

    let mut has_files = false;
    while let Some(child) = dir
        .next_entry()
        .await
        .map_err(|e| IOError::with_path(e, src))?
    {
        has_files = true;
        let src_child = child.path();
        files.append(
            &mut get_all_subfiles(&src_child, include_empty_dirs).await?,
        );
    }

    if !has_files && include_empty_dirs {
        files.push(src.to_path_buf());
    }

    Ok(files)
}
