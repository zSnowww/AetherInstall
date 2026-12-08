use crate::db::Registry;
use crate::error::Result;
use crate::model::{DiscoveredApp, InstalledApp};
use crate::version::{
    extract_appimage_version, extract_version_from_dir, make_slug, parse_semver_str,
};
use crate::xdg;
use chrono::Utc;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Scan `~/.local/share/applications/*.desktop` for user-installed portable apps inside `$HOME`
/// that are not yet tracked in AetherInstall's SQLite registry.
pub fn scan_existing_apps(registry: &Registry) -> Result<Vec<DiscoveredApp>> {
    let home = xdg::home_dir();
    let ddir = xdg::desktop_dir();
    if !ddir.is_dir() {
        return Ok(Vec::new());
    }

    let registered: HashSet<String> = registry.list_apps()?.into_iter().map(|a| a.slug).collect();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut found = Vec::new();

    let entries = fs::read_dir(&ddir)?;
    for entry in entries.flatten() {
        let desktop_path = entry.path();
        if desktop_path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let stem = desktop_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if stem.eq_ignore_ascii_case("aether-install")
            || stem.eq_ignore_ascii_case("com.aether.aetherinstall")
        {
            continue;
        }

        let Ok(txt) = fs::read_to_string(&desktop_path) else {
            continue;
        };
        let fields = parse_desktop_fields(&txt);
        if fields.no_display || fields.hidden {
            continue;
        }
        if fields.entry_type.as_deref().unwrap_or("Application") != "Application" {
            continue;
        }
        let Some(exec_raw) = fields.exec else {
            continue;
        };
        // Skip browser webapps / flatpak / system binaries
        let exec_low = exec_raw.to_lowercase();
        if exec_low.contains("--app=")
            || exec_low.starts_with("flatpak ")
            || exec_low.starts_with("/usr/")
            || exec_low.starts_with("/bin/")
            || exec_low.starts_with("/opt/")
        {
            continue;
        }

        let token = first_exec_token(&exec_raw);
        if token.is_empty() {
            continue;
        }
        let exe_path = if let Some(rest) = token.strip_prefix("~/") {
            home.join(rest)
        } else {
            PathBuf::from(&token)
        };
        if !exe_path.starts_with(&home) || !exe_path.is_file() {
            continue;
        }

        let real_exe = fs::canonicalize(&exe_path).unwrap_or_else(|_| exe_path.clone());
        if !real_exe.starts_with(&home) {
            continue;
        }

        let Some(mut app_dir) = real_exe.parent().map(Path::to_path_buf) else {
            continue;
        };
        if app_dir
            .file_name()
            .map(|n| n.to_string_lossy().eq_ignore_ascii_case("bin"))
            .unwrap_or(false)
            && let Some(parent) = app_dir.parent()
            && parent.starts_with(&home)
            && parent != home
            && parent != home.join(".local")
        {
            app_dir = parent.to_path_buf();
        }

        // Avoid adopting loose scripts sitting directly inside ~/.local/bin or $HOME
        if app_dir == home
            || app_dir == home.join(".local")
            || app_dir == home.join(".local/bin")
            || app_dir == xdg::data_home()
        {
            continue;
        }

        let title = fields.name.unwrap_or_else(|| stem.clone());
        let slug_source = if stem.to_lowercase().starts_with("appimagekit") {
            title
                .split(" (")
                .next()
                .unwrap_or(&title)
                .trim()
                .to_string()
        } else {
            stem.clone()
        };
        let slug = make_slug(&slug_source);
        if registered.contains(&slug) || !seen_dirs.insert(app_dir.clone()) {
            continue;
        }

        let version = fields
            .appimage_version
            .as_deref()
            .and_then(parse_semver_str)
            .or_else(|| extract_version_from_dir(&app_dir))
            .or_else(|| extract_appimage_version(&real_exe))
            .unwrap_or_else(|| "0.0.0".to_string());
        let icon_path = fields
            .icon
            .unwrap_or_else(|| "application-x-executable".to_string());

        found.push(DiscoveredApp {
            slug,
            title,
            version,
            install_dir: app_dir,
            exec_path: real_exe,
            desktop_path,
            icon_path,
        });
    }

    found.sort_by_key(|a| a.title.to_lowercase());
    Ok(found)
}

/// Adopt a discovered portable app into AetherInstall's SQLite registry without moving its files.
pub fn adopt_discovered_app(app: &DiscoveredApp, registry: &Registry) -> Result<InstalledApp> {
    let now = Utc::now().to_rfc3339();
    let bin_symlink = xdg::bin_dir().join(&app.slug);
    let record = InstalledApp {
        slug: app.slug.clone(),
        title: app.title.clone(),
        version: app.version.clone(),
        install_dir: app.install_dir.clone(),
        exec_path: app.exec_path.clone(),
        desktop_path: app.desktop_path.clone(),
        bin_symlink,
        icon_path: app.icon_path.clone(),
        source_archive: "adopted-existing".to_string(),
        github_repo: None,
        installed_at: now.clone(),
        updated_at: now,
        rollback_count: 0,
    };
    registry.upsert_app(&record)?;
    registry.record_history(&app.slug, "adopt", None, Some(&app.version))?;
    Ok(registry.get_app(&app.slug)?.unwrap_or(record))
}

#[derive(Default)]
struct DesktopFields {
    name: Option<String>,
    exec: Option<String>,
    icon: Option<String>,
    entry_type: Option<String>,
    appimage_version: Option<String>,
    no_display: bool,
    hidden: bool,
}

fn parse_desktop_fields(text: &str) -> DesktopFields {
    let mut f = DesktopFields::default();
    let mut in_main = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_main = t == "[Desktop Entry]";
            continue;
        }
        if !in_main || t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            let val = v.trim();
            match k.trim() {
                "Name" => f.name = Some(val.to_string()),
                "Exec" => f.exec = Some(val.to_string()),
                "Icon" => f.icon = Some(val.to_string()),
                "Type" => f.entry_type = Some(val.to_string()),
                "X-AppImage-Version" => f.appimage_version = Some(val.to_string()),
                "NoDisplay" => f.no_display = val.eq_ignore_ascii_case("true"),
                "Hidden" => f.hidden = val.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    f
}

fn first_exec_token(exec: &str) -> String {
    let trimmed = exec.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("").to_string()
    } else if let Some(rest) = trimmed.strip_prefix('\'') {
        rest.split('\'').next().unwrap_or("").to_string()
    } else {
        trimmed.split_whitespace().next().unwrap_or("").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_desktop_fields() {
        let sample = "[Desktop Entry]\nName=Antigravity IDE\nExec=\"/home/u/.local/share/antigravity-ide/bin/antigravity-ide\" %F\nIcon=antigravity\nType=Application\n";
        let f = parse_desktop_fields(sample);
        assert_eq!(f.name.as_deref(), Some("Antigravity IDE"));
        assert_eq!(f.icon.as_deref(), Some("antigravity"));
        assert_eq!(
            first_exec_token(f.exec.as_deref().unwrap()),
            "/home/u/.local/share/antigravity-ide/bin/antigravity-ide"
        );
    }
}
