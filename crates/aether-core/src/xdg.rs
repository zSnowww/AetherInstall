use crate::db::Registry;
use crate::error::Result;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn data_home() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| home_dir().join(".local/share"))
}

pub fn apps_dir() -> PathBuf {
    data_home().join("apps")
}

pub fn state_dir() -> PathBuf {
    data_home().join("aether-install")
}

pub fn snapshots_dir() -> PathBuf {
    state_dir().join("snapshots")
}

pub fn db_path() -> PathBuf {
    state_dir().join("registry.db")
}

pub fn bin_dir() -> PathBuf {
    home_dir().join(".local/bin")
}

pub fn desktop_dir() -> PathBuf {
    data_home().join("applications")
}

pub fn ensure_user_dirs() -> Result<()> {
    fs::create_dir_all(apps_dir())?;
    fs::create_dir_all(state_dir())?;
    fs::create_dir_all(snapshots_dir())?;
    fs::create_dir_all(bin_dir())?;
    fs::create_dir_all(desktop_dir())?;
    Ok(())
}

/// Locate an existing installation directory and `.desktop` file for `slug`.
pub fn find_existing_install(
    slug: &str,
    exec_basename: Option<&str>,
    registry: Option<&Registry>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    // 1. Check SQLite registry first
    if let Some(db) = registry
        && let Ok(Some(app)) = db.get_app(slug)
        && app.install_dir.is_dir()
    {
        let dp = if app.desktop_path.is_file() {
            Some(app.desktop_path)
        } else {
            None
        };
        return (Some(app.install_dir), dp);
    }

    // 2. Standard ~/.local/share/apps/<slug>
    let cand1 = apps_dir().join(slug);
    if cand1.is_dir() {
        let dp = desktop_dir().join(format!("{slug}.desktop"));
        return (Some(cand1), dp.is_file().then_some(dp));
    }

    // 3. Direct ~/.local/share/<slug> (e.g. ~/.local/share/antigravity-ide)
    let cand2 = data_home().join(slug);
    if cand2.is_dir() {
        let dp = desktop_dir().join(format!("{slug}.desktop"));
        return (Some(cand2), dp.is_file().then_some(dp));
    }

    // 4. Scan ~/.local/share/applications/*.desktop for matching slug or Exec basename
    let ddir = desktop_dir();
    if let Ok(entries) = fs::read_dir(&ddir) {
        let slug_low = slug.to_lowercase();
        let exec_low = exec_basename.map(|s| s.to_lowercase());
        let home = home_dir();

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let fn_slug = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let Ok(txt) = fs::read_to_string(&path) else {
                continue;
            };
            let Some(exec_line) = txt
                .lines()
                .find_map(|l| l.strip_prefix("Exec="))
                .map(str::trim)
            else {
                continue;
            };
            let exe_token = extract_first_token(exec_line);
            if exe_token.is_empty() {
                continue;
            }
            let exe_path = expand_tilde(&exe_token, &home);
            let exe_bn = exe_path
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();

            let matched = fn_slug == slug_low
                || exe_bn == slug_low
                || exec_low.as_deref() == Some(exe_bn.as_str());

            if matched && exe_path.is_file() {
                let real_exe = fs::canonicalize(&exe_path).unwrap_or(exe_path);
                if let Some(mut app_dir) = real_exe.parent().map(Path::to_path_buf) {
                    if app_dir
                        .file_name()
                        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("bin"))
                        .unwrap_or(false)
                        && let Some(parent) = app_dir.parent()
                    {
                        app_dir = parent.to_path_buf();
                    }
                    if app_dir.starts_with(&home) && app_dir.is_dir() {
                        return (Some(app_dir), Some(path));
                    }
                }
            }
        }
    }

    (None, None)
}

fn extract_first_token(exec: &str) -> String {
    let trimmed = exec.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("").to_string()
    } else if let Some(rest) = trimmed.strip_prefix('\'') {
        rest.split('\'').next().unwrap_or("").to_string()
    } else {
        trimmed.split_whitespace().next().unwrap_or("").to_string()
    }
}

fn expand_tilde(path: &str, home: &Path) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(path)
    }
}

pub fn write_desktop_entry(
    desktop_path: &Path,
    title: &str,
    exec_path: &Path,
    icon: &str,
) -> Result<()> {
    let content = format!(
        "[Desktop Entry]\n\
         Version=1.0\n\
         Type=Application\n\
         Name={title}\n\
         Exec=\"{}\" %F\n\
         Icon={icon}\n\
         Terminal=false\n\
         StartupNotify=true\n\
         Categories=Utility;Application;\n",
        exec_path.display()
    );
    fs::write(desktop_path, content)?;
    Ok(())
}

pub fn refresh_desktop_database() {
    let _ = Command::new("update-desktop-database")
        .arg(desktop_dir())
        .output();
}

/// Opt-in registration of AetherInstall as MIME handler for portable package formats.
pub fn register_mime_handlers(desktop_id: &str, include_archives: bool) -> Result<Vec<String>> {
    let mut mimes = vec!["application/x-appimage", "application/vnd.appimage"];
    if include_archives {
        mimes.extend([
            "application/x-compressed-tar",
            "application/gzip",
            "application/x-xz-compressed-tar",
            "application/x-zstd-compressed-tar",
            "application/x-bzip-compressed-tar",
            "application/x-bzip2-compressed-tar",
            "application/x-tar",
        ]);
    }
    let mut registered = Vec::new();
    for mime in mimes {
        let status = Command::new("xdg-mime")
            .args(["default", desktop_id, mime])
            .status();
        if matches!(status, Ok(s) if s.success()) {
            registered.push(mime.to_string());
        }
    }
    refresh_desktop_database();
    Ok(registered)
}
