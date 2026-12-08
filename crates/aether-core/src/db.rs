use crate::error::Result;
use crate::model::{HistoryEntry, InstalledApp, RollbackSnapshot};
use crate::xdg;
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

pub struct Registry {
    conn: Connection,
}

impl Registry {
    pub fn open_default() -> Result<Self> {
        xdg::ensure_user_dirs()?;
        Self::open(&xdg::db_path())
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let reg = Self { conn };
        reg.init_schema()?;
        Ok(reg)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let reg = Self { conn };
        reg.init_schema()?;
        Ok(reg)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;

             CREATE TABLE IF NOT EXISTS apps (
                 slug           TEXT PRIMARY KEY,
                 title          TEXT NOT NULL,
                 version        TEXT NOT NULL,
                 install_dir    TEXT NOT NULL,
                 exec_path      TEXT NOT NULL,
                 desktop_path   TEXT NOT NULL,
                 bin_symlink    TEXT NOT NULL,
                 icon_path      TEXT NOT NULL,
                 source_archive TEXT NOT NULL,
                 github_repo    TEXT,
                 installed_at   TEXT NOT NULL,
                 updated_at     TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS snapshots (
                 id           INTEGER PRIMARY KEY AUTOINCREMENT,
                 slug         TEXT NOT NULL,
                 version      TEXT NOT NULL,
                 snapshot_dir TEXT NOT NULL,
                 created_at   TEXT NOT NULL
             );

             CREATE INDEX IF NOT EXISTS idx_snapshots_slug
                 ON snapshots (slug, id DESC);

             CREATE TABLE IF NOT EXISTS history (
                 id           INTEGER PRIMARY KEY AUTOINCREMENT,
                 slug         TEXT NOT NULL,
                 action       TEXT NOT NULL,
                 from_version TEXT,
                 to_version   TEXT,
                 timestamp    TEXT NOT NULL
             );

             CREATE INDEX IF NOT EXISTS idx_history_slug
                 ON history (slug, id DESC);",
        )?;
        Ok(())
    }

    pub fn upsert_app(&self, app: &InstalledApp) -> Result<()> {
        self.conn.execute(
            "INSERT INTO apps (
                slug, title, version, install_dir, exec_path, desktop_path,
                bin_symlink, icon_path, source_archive, github_repo, installed_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(slug) DO UPDATE SET
                title = excluded.title,
                version = excluded.version,
                install_dir = excluded.install_dir,
                exec_path = excluded.exec_path,
                desktop_path = excluded.desktop_path,
                bin_symlink = excluded.bin_symlink,
                icon_path = excluded.icon_path,
                source_archive = excluded.source_archive,
                github_repo = COALESCE(excluded.github_repo, apps.github_repo),
                updated_at = excluded.updated_at",
            params![
                app.slug,
                app.title,
                app.version,
                app.install_dir.to_string_lossy().as_ref(),
                app.exec_path.to_string_lossy().as_ref(),
                app.desktop_path.to_string_lossy().as_ref(),
                app.bin_symlink.to_string_lossy().as_ref(),
                app.icon_path,
                app.source_archive,
                app.github_repo,
                app.installed_at,
                app.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_app(&self, slug: &str) -> Result<Option<InstalledApp>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.slug, a.title, a.version, a.install_dir, a.exec_path, a.desktop_path,
                    a.bin_symlink, a.icon_path, a.source_archive, a.github_repo,
                    a.installed_at, a.updated_at,
                    (SELECT COUNT(*) FROM snapshots s WHERE s.slug = a.slug) AS rollback_count
             FROM apps a
             WHERE a.slug = ?1",
        )?;
        let app = stmt
            .query_row(params![slug], row_to_installed_app)
            .optional()?;
        Ok(app)
    }

    pub fn list_apps(&self) -> Result<Vec<InstalledApp>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.slug, a.title, a.version, a.install_dir, a.exec_path, a.desktop_path,
                    a.bin_symlink, a.icon_path, a.source_archive, a.github_repo,
                    a.installed_at, a.updated_at,
                    (SELECT COUNT(*) FROM snapshots s WHERE s.slug = a.slug) AS rollback_count
             FROM apps a
             ORDER BY a.updated_at DESC, a.title ASC",
        )?;
        let rows = stmt.query_map([], row_to_installed_app)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_app(&self, slug: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM apps WHERE slug = ?1", params![slug])?;
        Ok(())
    }

    pub fn set_github_repo(&self, slug: &str, repo: Option<&str>) -> Result<bool> {
        let updated = self.conn.execute(
            "UPDATE apps SET github_repo = ?1, updated_at = ?2 WHERE slug = ?3",
            params![repo, Utc::now().to_rfc3339(), slug],
        )?;
        Ok(updated > 0)
    }

    pub fn set_version(&self, slug: &str, version: &str) -> Result<bool> {
        let updated = self.conn.execute(
            "UPDATE apps SET version = ?1, updated_at = ?2 WHERE slug = ?3",
            params![version, Utc::now().to_rfc3339(), slug],
        )?;
        Ok(updated > 0)
    }

    pub fn record_snapshot(
        &self,
        slug: &str,
        version: &str,
        snapshot_dir: &Path,
    ) -> Result<RollbackSnapshot> {
        let created_at = Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO snapshots (slug, version, snapshot_dir, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                slug,
                version,
                snapshot_dir.to_string_lossy().as_ref(),
                created_at
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        Ok(RollbackSnapshot {
            id,
            slug: slug.to_string(),
            version: version.to_string(),
            snapshot_dir: snapshot_dir.to_path_buf(),
            created_at,
        })
    }

    pub fn list_snapshots(&self, slug: &str) -> Result<Vec<RollbackSnapshot>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, version, snapshot_dir, created_at
             FROM snapshots
             WHERE slug = ?1
             ORDER BY id DESC",
        )?;
        let rows = stmt.query_map(params![slug], |r| {
            Ok(RollbackSnapshot {
                id: r.get(0)?,
                slug: r.get(1)?,
                version: r.get(2)?,
                snapshot_dir: PathBuf::from(r.get::<_, String>(3)?),
                created_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_snapshot(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM snapshots WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_snapshots_for_slug(&self, slug: &str) -> Result<Vec<RollbackSnapshot>> {
        let snaps = self.list_snapshots(slug)?;
        self.conn
            .execute("DELETE FROM snapshots WHERE slug = ?1", params![slug])?;
        Ok(snaps)
    }

    pub fn record_history(
        &self,
        slug: &str,
        action: &str,
        from_version: Option<&str>,
        to_version: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO history (slug, action, from_version, to_version, timestamp)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                slug,
                action,
                from_version,
                to_version,
                Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn list_history(&self, slug: Option<&str>, limit: usize) -> Result<Vec<HistoryEntry>> {
        let mut out = Vec::new();
        if let Some(s) = slug {
            let mut stmt = self.conn.prepare(
                "SELECT id, slug, action, from_version, to_version, timestamp
                 FROM history WHERE slug = ?1 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![s, limit as i64], row_to_history)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id, slug, action, from_version, to_version, timestamp
                 FROM history ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], row_to_history)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }
}

fn row_to_installed_app(r: &rusqlite::Row<'_>) -> rusqlite::Result<InstalledApp> {
    Ok(InstalledApp {
        slug: r.get(0)?,
        title: r.get(1)?,
        version: r.get(2)?,
        install_dir: PathBuf::from(r.get::<_, String>(3)?),
        exec_path: PathBuf::from(r.get::<_, String>(4)?),
        desktop_path: PathBuf::from(r.get::<_, String>(5)?),
        bin_symlink: PathBuf::from(r.get::<_, String>(6)?),
        icon_path: r.get(7)?,
        source_archive: r.get(8)?,
        github_repo: r.get(9)?,
        installed_at: r.get(10)?,
        updated_at: r.get(11)?,
        rollback_count: r.get::<_, i64>(12)?.max(0) as usize,
    })
}

fn row_to_history(r: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: r.get(0)?,
        slug: r.get(1)?,
        action: r.get(2)?,
        from_version: r.get(3)?,
        to_version: r.get(4)?,
        timestamp: r.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_registry_crud_and_snapshots() {
        let reg = Registry::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        let app = InstalledApp {
            slug: "demo-app".into(),
            title: "Demo App".into(),
            version: "1.0.0".into(),
            install_dir: PathBuf::from("/tmp/demo-app"),
            exec_path: PathBuf::from("/tmp/demo-app/bin/demo"),
            desktop_path: PathBuf::from("/tmp/demo-app.desktop"),
            bin_symlink: PathBuf::from("/tmp/demo-app-bin"),
            icon_path: "application-x-executable".into(),
            source_archive: "demo-1.0.0.tar.gz".into(),
            github_repo: Some("owner/demo".into()),
            installed_at: now.clone(),
            updated_at: now,
            rollback_count: 0,
        };
        reg.upsert_app(&app).unwrap();
        reg.record_snapshot("demo-app", "0.9.0", Path::new("/tmp/snap-0.9.0"))
            .unwrap();
        reg.record_history("demo-app", "update", Some("0.9.0"), Some("1.0.0"))
            .unwrap();

        let fetched = reg.get_app("demo-app").unwrap().unwrap();
        assert_eq!(fetched.version, "1.0.0");
        assert_eq!(fetched.rollback_count, 1);
        assert_eq!(fetched.github_repo.as_deref(), Some("owner/demo"));

        let hist = reg.list_history(Some("demo-app"), 10).unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].action, "update");
    }
}
