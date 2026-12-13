//! Reads the library of Modrinth App and launchers built on it.
//!
//! The database is opened read-only and only the instance tables are queried: accounts and tokens
//! stored in the same file are never touched.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};

use super::layout::{CopyScope, SourceInstance, bare_loader_version};

type InstanceRow = (
    String,
    String,
    Option<String>,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

const PROFILES_QUERY: &str = "
    SELECT path, name, icon_path, game_version, mod_loader, mod_loader_version,
        linked_project_id, linked_version_id
    FROM profiles ORDER BY name";

const INSTANCES_QUERY: &str = "
    SELECT i.path, i.name, i.icon_path, s.game_version, s.loader, s.loader_version,
        l.modrinth_project_id, l.modrinth_version_id
    FROM instances i
    JOIN instance_content_sets s ON s.id = i.applied_content_set_id
    LEFT JOIN instance_links l ON l.instance_id = i.id AND l.link_kind = 'modrinth_modpack'
    ORDER BY i.name";

pub async fn instances(root: &Path) -> crate::Result<Vec<SourceInstance>> {
    let database = root.join("app.db");
    if !database.is_file() {
        return Ok(Vec::new());
    }
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(&database)
                .read_only(true)
                .busy_timeout(Duration::from_secs(5)),
        )
        .await?;
    let result = read(&pool, root).await;
    pool.close().await;
    result
}

async fn has_table(pool: &SqlitePool, name: &str) -> crate::Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
    )
    .bind(name)
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

async fn read(
    pool: &SqlitePool,
    root: &Path,
) -> crate::Result<Vec<SourceInstance>> {
    let query = if has_table(pool, "instance_content_sets").await? {
        INSTANCES_QUERY
    } else if has_table(pool, "profiles").await? {
        PROFILES_QUERY
    } else {
        return Ok(Vec::new());
    };
    let rows: Vec<InstanceRow> = sqlx::query_as(query).fetch_all(pool).await?;
    // Profiles can be moved to another disk in the launcher settings.
    let custom_dir: Option<String> =
        sqlx::query_scalar("SELECT custom_dir FROM settings LIMIT 1")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .flatten();
    let profiles = custom_dir
        .map(PathBuf::from)
        .map(|path| path.join("profiles"))
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| root.join("profiles"));

    Ok(rows
        .into_iter()
        .map(|row| source_instance(&profiles, row))
        .filter(|instance| instance.game_dir.is_dir())
        .collect())
}

fn source_instance(profiles: &Path, row: InstanceRow) -> SourceInstance {
    let (
        path,
        name,
        icon,
        game_version,
        loader,
        loader_version,
        project_id,
        version_id,
    ) = row;
    let loader = match loader.as_str() {
        "fabric" => Some("fabric"),
        "quilt" => Some("quilt"),
        "forge" => Some("forge"),
        "neoforge" => Some("neoforge"),
        _ => None,
    };
    SourceInstance {
        game_dir: profiles.join(&path),
        id: path,
        name,
        loader,
        loader_version: loader
            .and(loader_version)
            .map(|version| bare_loader_version(&version, Some(&game_version))),
        game_version: Some(game_version),
        scope: CopyScope::Instance,
        icon: icon.map(PathBuf::from).filter(|path| path.is_file()),
        project_id,
        version_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn database(root: &Path, statements: &[&str]) {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(root.join("app.db"))
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        for statement in statements {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        pool.close().await;
    }

    #[tokio::test]
    async fn import_modrinth_reads_both_schemas() {
        let old = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(old.path().join("profiles/Old/mods")).unwrap();
        database(old.path(), &[
            "CREATE TABLE settings (custom_dir TEXT)",
            "INSERT INTO settings VALUES (NULL)",
            "CREATE TABLE profiles (path TEXT, name TEXT, icon_path TEXT, game_version TEXT, mod_loader TEXT, mod_loader_version TEXT, linked_project_id TEXT, linked_version_id TEXT)",
            "INSERT INTO profiles VALUES ('Old', 'Старая', NULL, '1.20.1', 'forge', '1.20.1-47.2.0', 'PROJECT1', 'VERSION1')",
            "INSERT INTO profiles VALUES ('Missing', 'Missing', NULL, '1.20.1', 'vanilla', NULL, NULL, NULL)",
        ]).await;
        let found = instances(old.path()).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Старая");
        assert_eq!(found[0].loader_version.as_deref(), Some("47.2.0"));
        assert_eq!(found[0].project_id.as_deref(), Some("PROJECT1"));

        let new = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(new.path().join("profiles/New")).unwrap();
        database(new.path(), &[
            "CREATE TABLE instances (id TEXT, path TEXT, name TEXT, icon_path TEXT, applied_content_set_id TEXT)",
            "CREATE TABLE instance_content_sets (id TEXT, game_version TEXT, loader TEXT, loader_version TEXT)",
            "CREATE TABLE instance_links (instance_id TEXT, link_kind TEXT, modrinth_project_id TEXT, modrinth_version_id TEXT)",
            "INSERT INTO instances VALUES ('1', 'New', 'New', NULL, 's')",
            "INSERT INTO instance_content_sets VALUES ('s', '26.3', 'fabric', '0.20.1')",
            "INSERT INTO instance_links VALUES ('1', 'unmanaged', NULL, NULL)",
        ]).await;
        let found = instances(new.path()).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].game_version.as_deref(), Some("26.3"));
        assert_eq!(found[0].loader, Some("fabric"));
        assert_eq!(found[0].project_id, None);
    }
}
