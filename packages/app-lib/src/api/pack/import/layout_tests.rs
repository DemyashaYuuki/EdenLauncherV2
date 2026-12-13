use super::*;
use std::fs;
use std::sync::atomic::{AtomicU32, Ordering};

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "eden-import-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, path: &str, content: &str) -> &Self {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
        self
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn relative(instance: &SourceInstance) -> Vec<String> {
    let mut files: Vec<String> =
        collect_files(&instance.game_dir, instance.scope)
            .unwrap()
            .into_iter()
            .map(|file| file.relative.to_string_lossy().replace('\\', "/"))
            .collect();
    files.sort();
    files
}

#[test]
fn ini_decodes_cyrillic_and_prefers_general() {
    let ini = parse_ini(
        "[General]\nname=\\x41c\\x43e\\x44f \\x441\\x431\\x43e\\x440\\x43a\\x430\nInstanceDir=\"D:/Games/My = dir\"\n[UI]\nname=other\n",
    );
    assert_eq!(ini["name"], "Моя сборка");
    assert_eq!(ini["InstanceDir"], "D:/Games/My = dir");
}

#[test]
fn prism_custom_instance_folder_icon_and_disabled_loader() {
    let folder = Folder::new();
    let elsewhere = Folder::new();
    folder
        .file(
            "prismlauncher.cfg",
            &format!(
                "[General]\nInstanceDir={}\n",
                elsewhere.0.to_string_lossy().replace('\\', "/")
            ),
        )
        .file("icons/eden.png", "png");
    elsewhere
        .file("pack/instance.cfg", "[General]\nname=Eden\niconKey=eden\nManagedPack=true\nManagedPackType=modrinth\nManagedPackID=AAAAAAAA\nManagedPackVersionID=BBBBBBBB\n")
        .file("pack/mmc-pack.json", r#"{"formatVersion":1,"components":[
            {"uid":"org.lwjgl3","version":"3.3.1"},
            {"uid":"net.minecraft","version":"1.21.1"},
            {"uid":"net.minecraftforge","version":"52.0.1","disabled":true},
            {"uid":"net.fabricmc.intermediary","version":"1.21.1"},
            {"uid":"net.fabricmc.fabric-loader","version":"0.16.5"}]}"#)
        .file("pack/minecraft/mods/a.jar", "x")
        .file("pack/minecraft/mods/b.jar.disabled", "x")
        .file("pack/minecraft/logs/latest.log", "x")
        .file("not-an-instance/readme.txt", "x");
    let found = mmc_instances(&folder.0);
    assert_eq!(found.len(), 1);
    let instance = &found[0];
    assert_eq!(instance.id, "pack");
    assert_eq!(instance.name, "Eden");
    assert_eq!(instance.game_version.as_deref(), Some("1.21.1"));
    assert_eq!(instance.loader, Some("fabric"));
    assert_eq!(instance.loader_version.as_deref(), Some("0.16.5"));
    assert_eq!(instance.icon, Some(folder.0.join("icons/eden.png")));
    assert_eq!(instance.project_id.as_deref(), Some("AAAAAAAA"));
    assert_eq!(count_mods(instance), 2);
    assert_eq!(relative(instance), ["mods/a.jar", "mods/b.jar.disabled"]);
}

#[test]
fn xmcl_root_file_external_instance_and_bedrock() {
    let app_data = Folder::new();
    let data = Folder::new();
    let external = Folder::new();
    let external_path = external.0.to_string_lossy().into_owned();
    app_data
        .file("root", &format!("{}\n", data.0.display()))
        .file(
            "instances.json",
            &serde_json::json!({"selectedInstance": "", "instances": ["One", external_path]})
                .to_string(),
        );
    data.file("instances/One/instance.json", r#"{"name":"Первая","runtime":{"minecraft":"1.20.1","forge":"1.20.1-47.2.0","fabricLoader":""}}"#)
        .file("instances/One/config/a.toml", "x")
        .file("instances/Bedrock/instance.json", r#"{"name":"B","edition":"bedrock","runtime":{"minecraft":"1.21"}}"#)
        // ATLauncher also has instance.json, but without `runtime`.
        .file("instances/Atl/instance.json", r#"{"id":"1.20.1","launcher":{"name":"x"}}"#);
    external.file(
        "instance.json",
        r#"{"name":"","runtime":{"minecraft":"26.3","fabricLoader":"0.20.1"}}"#,
    );
    let found = xmcl_instances(&app_data.0);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].name, "Первая");
    assert_eq!(found[0].loader, Some("forge"));
    assert_eq!(found[0].loader_version.as_deref(), Some("47.2.0"));
    assert_eq!(relative(&found[0]), ["config/a.toml"]);
    assert_eq!(found[1].id, external_path);
    assert_eq!(found[1].game_version.as_deref(), Some("26.3"));
}

const VANILLA: &str = r#"{"id":"1.20.1","assets":"5","libraries":[],"arguments":{"game":["--username","${name}"]}}"#;

#[test]
fn version_json_variants() {
    let folder = Folder::new();
    folder
        .file("1.20.1/1.20.1.json", VANILLA)
        .file("1.20.1-forge-47.2.0/1.20.1-forge-47.2.0.json", r#"{"id":"1.20.1-forge-47.2.0","inheritsFrom":"1.20.1","arguments":{"game":["--fml.forgeVersion","47.2.0","--fml.mcVersion","1.20.1"]},"libraries":[{"name":"net.minecraftforge:fmlloader:1.20.1-47.2.0"}]}"#)
        .file("neoforge-21.1.80/neoforge-21.1.80.json", r#"{"id":"neoforge-21.1.80","inheritsFrom":"1.21.1","arguments":{"game":["--fml.neoForgeVersion","21.1.80","--fml.mcVersion","1.21.1"]}}"#)
        .file("fabric-loader-0.16.5-1.21.1/fabric-loader-0.16.5-1.21.1.json", r#"{"id":"x","inheritsFrom":"1.21.1","libraries":[{"name":"net.fabricmc:intermediary:1.21.1"},{"name":"net.fabricmc:fabric-loader:0.16.5"}]}"#)
        .file("1.7.10-Forge/1.7.10-Forge.json", r#"{"id":"1.7.10-Forge","inheritsFrom":"1.7.10","libraries":[{"name":"net.minecraftforge:forge:1.7.10-10.13.4.1614-1.7.10"}]}"#)
        .file("Моя сборка/Моя сборка.json", r#"{"id":"Моя сборка","jar":"1.19.2","family":"Fabric-1.19","assets":"1.19","libraries":[{"name":"net.fabricmc:fabric-loader:0.14.9"}]}"#)
        .file("loop/loop.json", r#"{"id":"loop","inheritsFrom":"loop"}"#)
        .file("evil/evil.json", r#"{"id":"evil","inheritsFrom":"../../secret"}"#);
    let get = |id: &str| {
        let version = resolve_version(&folder.0, id).unwrap();
        (
            version.game_version.unwrap_or_default(),
            version.loader.unwrap_or("vanilla"),
            version.loader_version.unwrap_or_default(),
        )
    };
    let owned =
        |a: &str, b: &'static str, c: &str| (a.to_string(), b, c.to_string());
    assert_eq!(get("1.20.1"), owned("1.20.1", "vanilla", ""));
    assert_eq!(
        get("1.20.1-forge-47.2.0"),
        owned("1.20.1", "forge", "47.2.0")
    );
    assert_eq!(
        get("neoforge-21.1.80"),
        owned("1.21.1", "neoforge", "21.1.80")
    );
    assert_eq!(
        get("fabric-loader-0.16.5-1.21.1"),
        owned("1.21.1", "fabric", "0.16.5")
    );
    assert_eq!(
        get("1.7.10-Forge"),
        owned("1.7.10", "forge", "10.13.4.1614")
    );
    assert_eq!(get("Моя сборка"), owned("1.19.2", "fabric", "0.14.9"));
    // Must terminate and must not leave the versions folder.
    resolve_version(&folder.0, "loop").unwrap();
    resolve_version(&folder.0, "evil").unwrap();
}

#[test]
fn legacy_launcher_home_folders() {
    let folder = Folder::new();
    folder
        .file("versions/1.20.1/1.20.1.json", VANILLA)
        .file("versions/Fabric 1.20.1/Fabric 1.20.1.json", r#"{"id":"Fabric 1.20.1","jar":"1.20.1","family":"Fabric-1.20","libraries":[{"name":"net.fabricmc:fabric-loader:0.15.0"}]}"#)
        .file("home/Fabric-1.20/mods/sodium.jar", "x")
        .file("home/1.20.1/saves/World/level.dat", "x");
    let found = dotminecraft_instances(&folder.0);
    assert_eq!(found.len(), 2);
    let by_name =
        |name: &str| found.iter().find(|entry| entry.name == name).unwrap();
    assert_eq!(
        by_name("Fabric 1.20.1").game_dir,
        folder.0.join("home/Fabric-1.20")
    );
    assert_eq!(by_name("1.20.1").game_dir, folder.0.join("home/1.20.1"));
    assert_eq!(relative(by_name("Fabric 1.20.1")), ["mods/sodium.jar"]);
}

#[test]
fn shared_folder_never_copies_accounts() {
    let folder = Folder::new();
    folder
        .file("versions/1.20.1/1.20.1.json", VANILLA)
        .file("versions/fab/fab.json", r#"{"id":"fab","inheritsFrom":"1.20.1","libraries":[{"name":"net.fabricmc:fabric-loader:0.15.0"}]}"#)
        .file("launcher_profiles.json", r#"{"profiles":{"a":{"name":"Fabric","lastVersionId":"fab"},"b":{"name":"","lastVersionId":"1.20.1"}}}"#)
        .file("launcher_accounts.json", "token")
        .file("launcher_accounts_microsoft_store.json", "token")
        .file("libraries/a.jar", "x")
        .file("options.txt", "x")
        .file("mods/a.jar", "x");
    let found = dotminecraft_instances(&folder.0);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].name, "Fabric");
    assert_eq!(relative(&found[0]), ["mods/a.jar", "options.txt"]);
    assert_eq!(found[1].name, "Minecraft 1.20.1");
    assert_eq!(relative(&found[1]), ["options.txt"]);
}

#[test]
fn tlauncher_modpack_inside_versions() {
    let folder = Folder::new();
    folder
        .file("versions/Pack/Pack.json", r#"{"id":"Pack","jar":"1.12.2","libraries":[{"name":"net.minecraftforge:forge:1.12.2-14.23.5.2860"}]}"#)
        .file("versions/Pack/Pack.jar", "x")
        .file("versions/Pack/mods/jei.jar", "x");
    let found = dotminecraft_instances(&folder.0);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].loader_version.as_deref(), Some("14.23.5.2860"));
    assert_eq!(relative(&found[0]), ["mods/jei.jar"]);
}

#[test]
fn legacy_moved_game_folder() {
    let settings = Folder::new();
    let game = Folder::new();
    fs::create_dir_all(game.0.join("versions")).unwrap();
    let escaped = game
        .0
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace(':', "\\:");
    settings.file(
        "legacy/Minecraft/launcher.properties",
        &format!("#comment\nminecraft.gamedir.separate=version\nminecraft.gamedir={escaped}\n"),
    );
    assert_eq!(legacy_configured_folder(&settings.0), Some(game.0.clone()));
}

/// Reads the real launchers of this computer; run by hand with `--ignored --nocapture`.
#[test]
#[ignore]
fn print_local_launchers() {
    let Some(root) = std::env::var_os("EDEN_IMPORT_ROOT").map(PathBuf::from)
    else {
        return;
    };
    for instance in dotminecraft_instances(&root)
        .into_iter()
        .chain(mmc_instances(&root))
        .chain(xmcl_instances(&root))
    {
        let files = collect_files(&instance.game_dir, instance.scope).unwrap();
        println!(
            "{} | {} | {:?} {:?} {:?} | files {} bytes {} mods {}",
            instance.id,
            instance.name,
            instance.game_version,
            instance.loader,
            instance.loader_version,
            files.len(),
            files.iter().map(|file| file.size).sum::<u64>(),
            count_mods(&instance),
        );
    }
}
