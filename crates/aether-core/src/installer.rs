use crate::db::Registry;
use crate::error::{AetherError, Result};
use crate::inspector::SKIP_BIN_PATTERNS;
use crate::model::{
    ArchiveFormat, InstallResult, InstalledApp, PackageInspection, PackageKind, RollbackSnapshot,
};
use crate::version::strip_archive_ext;
use crate::xdg;
use bzip2::read::BzDecoder;
use chrono::Utc;
use flate2::read::GzDecoder;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;
use xz2::read::XzDecoder;
use zstd::stream::read::Decoder as ZstdDecoder;

const MAX_SNAPSHOTS_PER_APP: usize = 3;

pub type ProgressCb<'a> = &'a mut dyn FnMut(f64, &str);

fn validate_safe_rel_path(raw: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => clean.push(seg),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AetherError::UnsafePath(raw.display().to_string()));
            }
        }
    }
    Ok(clean)
}

/// Resolve `rel` below `dest`, following the symlinks already on disk, and fail if any step leaves
/// `dest`. Checking each link on its own is not enough: a link can be harmless when read as text and
/// still escape when its path goes through another link. Components that don't exist yet are kept.
fn resolve_inside(dest: &Path, rel: &Path) -> Result<PathBuf> {
    // Same limit Linux applies before returning ELOOP.
    const MAX_LINKS: usize = 40;

    let unsafe_path = || AetherError::UnsafePath(rel.display().to_string());
    let push_reversed = |pending: &mut Vec<OsString>, path: &Path| {
        pending.extend(path.components().rev().map(|c| c.as_os_str().to_owned()));
    };

    let mut pending = Vec::new();
    push_reversed(&mut pending, rel);
    let mut current = dest.to_path_buf();
    let mut links = 0;

    while let Some(part) = pending.pop() {
        match Path::new(&part).components().next() {
            None | Some(Component::CurDir) => {}
            Some(Component::ParentDir) => {
                if current == dest {
                    return Err(unsafe_path());
                }
                current.pop();
            }
            Some(Component::RootDir | Component::Prefix(_)) => return Err(unsafe_path()),
            Some(Component::Normal(name)) => {
                let next = current.join(name);
                if next.is_symlink() {
                    links += 1;
                    if links > MAX_LINKS {
                        return Err(unsafe_path());
                    }
                    push_reversed(&mut pending, &fs::read_link(&next)?);
                } else {
                    current = next;
                }
            }
        }
    }
    Ok(current)
}

fn safe_unpack_tar<R: Read>(reader: R, dest: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(reader);
    archive.set_preserve_permissions(true);
    archive.set_preserve_mtime(true);
    let mut links: Vec<PathBuf> = Vec::new();

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let raw_path = entry.path()?.into_owned();
        let rel = validate_safe_rel_path(&raw_path)?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        // Links extracted earlier must not redirect this entry outside dest.
        if let Some(parent) = rel.parent() {
            resolve_inside(dest, parent)?;
        }
        let target_path = dest.join(&rel);
        let entry_type = entry.header().entry_type();

        if entry_type.is_symlink() || entry_type.is_hard_link() {
            if let Ok(Some(link_target)) = entry.link_name() {
                if link_target.is_absolute() {
                    return Err(AetherError::UnsafePath(format!(
                        "{} -> {}",
                        rel.display(),
                        link_target.display()
                    )));
                }
                // Verify resolved link does not escape dest
                let parent = target_path.parent().unwrap_or(dest);
                let mut normalized = parent.to_path_buf();
                for c in link_target.components() {
                    match c {
                        Component::CurDir => {}
                        Component::Normal(s) => normalized.push(s),
                        Component::ParentDir => {
                            if !normalized.pop() || !normalized.starts_with(dest) {
                                return Err(AetherError::UnsafePath(format!(
                                    "{} -> {}",
                                    rel.display(),
                                    link_target.display()
                                )));
                            }
                        }
                        Component::RootDir | Component::Prefix(_) => {
                            return Err(AetherError::UnsafePath(link_target.display().to_string()));
                        }
                    }
                }
                if let Some(p) = target_path.parent() {
                    fs::create_dir_all(p)?;
                }
                if target_path.exists() || target_path.is_symlink() {
                    let _ = fs::remove_file(&target_path);
                }
                if entry_type.is_symlink() {
                    symlink(&link_target, &target_path)?;
                } else {
                    let src_rel = validate_safe_rel_path(&link_target)?;
                    resolve_inside(dest, &src_rel)?;
                    let hard_src = dest.join(&src_rel);
                    if hard_src.exists() {
                        fs::hard_link(&hard_src, &target_path)?;
                    }
                }
                links.push(rel);
            }
            continue;
        }

        if let Some(p) = target_path.parent() {
            fs::create_dir_all(p)?;
        }
        if entry_type.is_dir() {
            resolve_inside(dest, &rel)?;
        }
        entry.unpack(&target_path)?;
    }

    // A link may point through another one that was extracted after it, so check them all again.
    for rel in &links {
        resolve_inside(dest, rel)?;
    }
    Ok(())
}

fn safe_unpack_zip(archive_path: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?;
        let rel = validate_safe_rel_path(Path::new(name.as_ref()))?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target_path = dest.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&target_path)?;
        } else {
            if let Some(p) = target_path.parent() {
                fs::create_dir_all(p)?;
            }
            let mut out = File::create(&target_path)?;
            std::io::copy(&mut entry, &mut out)?;
            if let Some(mode) = entry.unix_mode() {
                let _ = fs::set_permissions(&target_path, fs::Permissions::from_mode(mode & 0o777));
            }
        }
    }
    Ok(())
}

pub fn safe_extract_archive(archive_path: &Path, format: ArchiveFormat, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    match format {
        ArchiveFormat::TarGz => {
            let f = BufReader::with_capacity(256 * 1024, File::open(archive_path)?);
            safe_unpack_tar(GzDecoder::new(f), dest)
        }
        ArchiveFormat::TarXz => {
            let f = BufReader::with_capacity(256 * 1024, File::open(archive_path)?);
            safe_unpack_tar(XzDecoder::new(f), dest)
        }
        ArchiveFormat::TarZst => {
            let f = BufReader::with_capacity(256 * 1024, File::open(archive_path)?);
            safe_unpack_tar(ZstdDecoder::new(f)?, dest)
        }
        ArchiveFormat::TarBz2 => {
            let f = BufReader::with_capacity(256 * 1024, File::open(archive_path)?);
            safe_unpack_tar(BzDecoder::new(f), dest)
        }
        ArchiveFormat::Tar => {
            let f = BufReader::with_capacity(256 * 1024, File::open(archive_path)?);
            safe_unpack_tar(f, dest)
        }
        ArchiveFormat::Zip => safe_unpack_zip(archive_path, dest),
        ArchiveFormat::AppImage => Err(AetherError::UnsupportedFormat(
            "AppImage does not need archive extraction".into(),
        )),
    }
}

fn unwrap_single_root(dir: &Path) -> PathBuf {
    let Ok(rd) = fs::read_dir(dir) else {
        return dir.to_path_buf();
    };
    let visible: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            !p.file_name()
                .map(|n| n.to_string_lossy().starts_with('.'))
                .unwrap_or(false)
        })
        .collect();
    if visible.len() == 1 && visible[0].is_dir() {
        visible[0].clone()
    } else {
        dir.to_path_buf()
    }
}

fn is_elf_or_script(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut head = [0u8; 4];
    let Ok(n) = f.read(&mut head) else {
        return false;
    };
    (n >= 4 && head == *b"\x7fELF") || (n >= 2 && &head[..2] == b"#!")
}

fn find_best_executable(root_dir: &Path, slug: &str, hint_rel: &str) -> Option<PathBuf> {
    if !hint_rel.is_empty() {
        let direct = root_dir.join(hint_rel);
        if direct.is_file() {
            return Some(direct);
        }
        if let Some((_, stripped)) = hint_rel.split_once('/') {
            let unwrapped = root_dir.join(stripped);
            if unwrapped.is_file() {
                return Some(unwrapped);
            }
        }
    }

    let mut cands: Vec<(i32, PathBuf)> = Vec::new();
    for entry in WalkDir::new(root_dir).max_depth(4).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        let bn = p
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if SKIP_BIN_PATTERNS.iter().any(|pat| bn.contains(pat)) {
            continue;
        }
        let is_exec = fs::metadata(p)
            .map(|m| (m.permissions().mode() & 0o111) != 0)
            .unwrap_or(false);
        if !is_exec || !is_elf_or_script(p) {
            continue;
        }
        let rel_str = p
            .strip_prefix(root_dir)
            .unwrap_or(p)
            .to_string_lossy()
            .to_lowercase();
        let depth = rel_str.matches('/').count();
        let mut score = 0;
        if bn == slug || bn.contains(slug) {
            score += 50;
        }
        if format!("/{rel_str}").contains("/bin/") {
            score += 25;
        }
        if depth <= 1 {
            score += 20;
        }
        if bn.ends_with(".sh") {
            score -= 10;
        }
        cands.push((score, p.to_path_buf()));
    }
    cands.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.as_os_str().len().cmp(&b.1.as_os_str().len()))
    });
    cands.into_iter().next().map(|(_, p)| p)
}

fn find_best_icon(root_dir: &Path, slug: &str) -> String {
    let mut cands: Vec<(i32, PathBuf)> = Vec::new();
    for entry in WalkDir::new(root_dir).max_depth(5).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        let bn = p
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !(bn.ends_with(".svg") || bn.ends_with(".png")) {
            continue;
        }
        let mut score = if bn.ends_with(".svg") { 30 } else { 15 };
        if bn.contains(slug) {
            score += 40;
        }
        if bn.contains("icon") || bn.contains("logo") || bn.contains("app") {
            score += 20;
        }
        if bn.contains("512") || bn.contains("256") {
            score += 15;
        }
        if bn.contains("16") || bn.contains("24") || bn.contains("symbolic") {
            score -= 20;
        }
        cands.push((score, p.to_path_buf()));
    }
    cands.sort_by_key(|a| std::cmp::Reverse(a.0));
    cands
        .into_iter()
        .next()
        .map(|(_, p)| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "application-x-executable".to_string())
}

fn extract_appimage_icon(appimage_path: &Path, dest_dir: &Path, slug: &str) -> Option<String> {
    let tmp = dest_dir.join(".aether-appimage-icon-tmp");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).ok()?;

    // Extract .DirIcon (and fallback top-level icons) cleanly without running the app
    for pattern in [".DirIcon", "*.svg", "*.png"] {
        let _ = Command::new(appimage_path)
            .args(["--appimage-extract", pattern])
            .current_dir(&tmp)
            .env("APPIMAGE_EXTRACT_AND_RUN", "0")
            .output();

        let sq = tmp.join("squashfs-root");
        if !sq.is_dir() {
            continue;
        }

        // Check .DirIcon first (may be symlink inside squashfs-root)
        let dir_icon = sq.join(".DirIcon");
        if dir_icon.exists() {
            let resolved = fs::canonicalize(&dir_icon).unwrap_or(dir_icon);
            if resolved.is_file() {
                let ext = detect_image_ext(&resolved);
                let target = dest_dir.join(format!("{slug}-icon.{ext}"));
                if fs::copy(&resolved, &target).is_ok() {
                    let _ = fs::remove_dir_all(&tmp);
                    return Some(target.to_string_lossy().into_owned());
                }
            }
        }

        let found = find_best_icon(&sq, slug);
        if found != "application-x-executable" {
            let p = PathBuf::from(&found);
            if p.is_file() {
                let ext = detect_image_ext(&p);
                let target = dest_dir.join(format!("{slug}-icon.{ext}"));
                if fs::copy(&p, &target).is_ok() {
                    let _ = fs::remove_dir_all(&tmp);
                    return Some(target.to_string_lossy().into_owned());
                }
            }
        }
    }

    let _ = fs::remove_dir_all(&tmp);
    None
}

fn detect_image_ext(path: &Path) -> &'static str {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if ext.eq_ignore_ascii_case("svg") {
            return "svg";
        }
        if ext.eq_ignore_ascii_case("png") {
            return "png";
        }
    }
    if let Ok(mut f) = File::open(path) {
        let mut head = [0u8; 64];
        if let Ok(n) = f.read(&mut head) {
            let s = String::from_utf8_lossy(&head[..n]).to_lowercase();
            if s.contains("<svg") || s.contains("<?xml") {
                return "svg";
            }
        }
    }
    "png"
}

fn write_receipt(dest: &Path, info: &PackageInspection, version: &str) -> Result<()> {
    let receipt = serde_json::json!({
        "managed_by": "aether-install",
        "slug": info.slug,
        "title": info.title,
        "version": version,
        "source_archive": info.filename,
        "updated_at": Utc::now().to_rfc3339(),
    });
    fs::write(
        dest.join(".aether-install.json"),
        serde_json::to_string_pretty(&receipt)?,
    )?;
    Ok(())
}

fn prune_old_snapshots(slug: &str, registry: &Registry) -> Result<()> {
    let snaps = registry.list_snapshots(slug)?;
    if snaps.len() <= MAX_SNAPSHOTS_PER_APP {
        return Ok(());
    }
    let home = xdg::home_dir();
    for old in snaps.into_iter().skip(MAX_SNAPSHOTS_PER_APP) {
        if old.snapshot_dir.starts_with(&home) && old.snapshot_dir.exists() {
            let _ = fs::remove_dir_all(&old.snapshot_dir);
        }
        registry.delete_snapshot(old.id)?;
    }
    Ok(())
}

/// Install a new portable application or atomically update an existing one with rollback snapshot.
pub fn install_or_update(
    info: &PackageInspection,
    registry: &Registry,
    progress: ProgressCb<'_>,
) -> Result<InstallResult> {
    if !info.kind.is_installable() {
        return Err(AetherError::NoExecutableFound);
    }

    xdg::ensure_user_dirs()?;

    let dest = info.installed_dir.clone();
    let parent_dir = dest
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(xdg::apps_dir);
    fs::create_dir_all(&parent_dir)?;

    let ts = Utc::now().format("%Y%m%d%H%M%S").to_string();
    let stage_root = parent_dir.join(format!(".aether-stage-{}-{ts}", info.slug));
    fs::create_dir_all(&stage_root)?;

    let version_str = info
        .new_version
        .clone()
        .unwrap_or_else(|| "0.0.0".to_string());

    let extract_res: Result<(PathBuf, String)> = (|| {
        if info.kind == PackageKind::AppImage {
            progress(0.30, "Preparando AppImage…");
            let app_target = stage_root.join(&info.filename);
            fs::copy(&info.path, &app_target)?;
            fs::set_permissions(&app_target, fs::Permissions::from_mode(0o755))?;
            Ok((stage_root.clone(), info.filename.clone()))
        } else {
            progress(0.20, "Extrayendo paquete de forma segura…");
            safe_extract_archive(&info.path, info.format, &stage_root)?;
            progress(0.55, "Verificando ejecutables e íconos…");
            let content_root = unwrap_single_root(&stage_root);
            let exe = find_best_executable(&content_root, &info.slug, &info.exec_hint)
                .ok_or(AetherError::NoExecutableFound)?;
            let exe_rel = exe
                .strip_prefix(&content_root)
                .unwrap_or(&exe)
                .to_string_lossy()
                .into_owned();
            Ok((content_root, exe_rel))
        }
    })();

    let (staged_payload, exe_rel) = match extract_res {
        Ok(pair) => pair,
        Err(e) => {
            let _ = fs::remove_dir_all(&stage_root);
            return Err(e);
        }
    };

    // Create rollback snapshot if upgrading/reinstalling an existing directory
    let mut snapshot_created: Option<RollbackSnapshot> = None;
    let mut temp_backup_for_rollback: Option<PathBuf> = None;

    if dest.exists() {
        progress(0.72, "Creando snapshot de rollback…");
        let snap_parent = xdg::snapshots_dir().join(&info.slug);
        fs::create_dir_all(&snap_parent)?;
        let old_ver = info
            .old_version
            .clone()
            .unwrap_or_else(|| "unknown".to_string());
        let snap_dir = snap_parent.join(format!("{ts}-{old_ver}"));
        fs::rename(&dest, &snap_dir)?;
        temp_backup_for_rollback = Some(snap_dir.clone());
        let snap = registry.record_snapshot(&info.slug, &old_ver, &snap_dir)?;
        snapshot_created = Some(snap);
    }

    // Atomic swap into final destination
    progress(0.80, "Aplicando instalación atómica…");
    if let Err(e) = fs::rename(&staged_payload, &dest) {
        // Restore previous installation on failure
        if let Some(bak) = temp_backup_for_rollback {
            let _ = fs::rename(&bak, &dest);
            if let Some(snap) = snapshot_created {
                let _ = registry.delete_snapshot(snap.id);
            }
        }
        let _ = fs::remove_dir_all(&stage_root);
        return Err(e.into());
    }
    if stage_root.exists() && stage_root != dest {
        let _ = fs::remove_dir_all(&stage_root);
    }

    let exec_path = dest.join(&exe_rel);
    if exec_path.is_file() {
        let _ = fs::set_permissions(&exec_path, fs::Permissions::from_mode(0o755));
    }

    write_receipt(&dest, info, &version_str)?;
    let icon_path = if info.kind == PackageKind::AppImage {
        extract_appimage_icon(&exec_path, &dest, &info.slug)
            .unwrap_or_else(|| find_best_icon(&dest, &info.slug))
    } else {
        find_best_icon(&dest, &info.slug)
    };

    progress(0.90, "Actualizando accesos directos y registro SQLite…");
    let bin_symlink = xdg::bin_dir().join(&info.slug);
    if bin_symlink.exists() || bin_symlink.is_symlink() {
        let _ = fs::remove_file(&bin_symlink);
    }
    let _ = symlink(&exec_path, &bin_symlink);

    let desktop_path = info
        .existing_desktop
        .clone()
        .unwrap_or_else(|| xdg::desktop_dir().join(format!("{}.desktop", info.slug)));
    let preserved_desktop = info.installed && desktop_path.is_file();
    if !preserved_desktop {
        xdg::write_desktop_entry(&desktop_path, &info.title, &exec_path, &icon_path)?;
    }
    xdg::refresh_desktop_database();

    let now = Utc::now().to_rfc3339();
    let prev = registry.get_app(&info.slug)?;
    let installed_at = prev
        .as_ref()
        .map(|a| a.installed_at.clone())
        .unwrap_or_else(|| now.clone());
    let github_repo = prev.as_ref().and_then(|a| a.github_repo.clone());

    let app = InstalledApp {
        slug: info.slug.clone(),
        title: info.title.clone(),
        version: version_str.clone(),
        install_dir: dest,
        exec_path,
        desktop_path,
        bin_symlink,
        icon_path,
        source_archive: info.filename.clone(),
        github_repo,
        installed_at,
        updated_at: now,
        rollback_count: registry.list_snapshots(&info.slug)?.len(),
    };
    registry.upsert_app(&app)?;

    let action = if info.installed { "update" } else { "install" };
    registry.record_history(
        &info.slug,
        action,
        info.old_version.as_deref(),
        Some(&version_str),
    )?;
    prune_old_snapshots(&info.slug, registry)?;

    let updated_app = registry.get_app(&info.slug)?.unwrap_or(app);
    progress(1.0, "Completado");
    Ok(InstallResult {
        app: updated_app,
        snapshot_created,
        preserved_desktop,
    })
}

/// Atomically restore an application to its latest (or chosen) rollback snapshot.
pub fn rollback_app(
    slug: &str,
    snapshot_id: Option<i64>,
    registry: &Registry,
) -> Result<InstalledApp> {
    let app = registry
        .get_app(slug)?
        .ok_or_else(|| AetherError::AppNotRegistered(slug.to_string()))?;

    let snaps = registry.list_snapshots(slug)?;
    let target_snap = match snapshot_id {
        Some(id) => snaps.into_iter().find(|s| s.id == id),
        None => snaps.into_iter().next(),
    }
    .ok_or_else(|| AetherError::NoRollbackAvailable(slug.to_string()))?;

    if !target_snap.snapshot_dir.is_dir() {
        return Err(AetherError::NotFound(target_snap.snapshot_dir));
    }

    let home = xdg::home_dir();
    if !app.install_dir.starts_with(&home) {
        return Err(AetherError::UnsafeDeletePath(app.install_dir));
    }

    let ts = Utc::now().format("%Y%m%d%H%M%S").to_string();
    let old_cur_backup = app
        .install_dir
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"))
        .join(format!(".aether-prerollback-{slug}-{ts}"));

    if app.install_dir.exists() {
        fs::rename(&app.install_dir, &old_cur_backup)?;
    }

    if let Err(e) = fs::rename(&target_snap.snapshot_dir, &app.install_dir) {
        if old_cur_backup.exists() {
            let _ = fs::rename(&old_cur_backup, &app.install_dir);
        }
        return Err(e.into());
    }

    if old_cur_backup.exists() {
        let _ = fs::remove_dir_all(&old_cur_backup);
    }
    registry.delete_snapshot(target_snap.id)?;

    let exec_path = if app.exec_path.is_file() {
        app.exec_path.clone()
    } else {
        find_best_executable(&app.install_dir, slug, "").unwrap_or_else(|| app.exec_path.clone())
    };
    if app.bin_symlink.exists() || app.bin_symlink.is_symlink() {
        let _ = fs::remove_file(&app.bin_symlink);
    }
    let _ = symlink(&exec_path, &app.bin_symlink);

    let now = Utc::now().to_rfc3339();
    let restored = InstalledApp {
        version: target_snap.version.clone(),
        exec_path,
        updated_at: now,
        ..app.clone()
    };
    registry.upsert_app(&restored)?;
    registry.record_history(
        slug,
        "rollback",
        Some(&app.version),
        Some(&target_snap.version),
    )?;

    Ok(registry.get_app(slug)?.unwrap_or(restored))
}

/// Safely extract an archive into a sibling directory next to the archive file.
pub fn extract_here(info: &PackageInspection, progress: ProgressCb<'_>) -> Result<PathBuf> {
    let parent = info
        .path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(xdg::home_dir);
    let base = strip_archive_ext(&info.filename);
    let mut dest = parent.join(&base);
    if dest.exists() {
        let mut idx = 2usize;
        while parent.join(format!("{base} ({idx})")).exists() {
            idx += 1;
        }
        dest = parent.join(format!("{base} ({idx})"));
    }

    let ts = Utc::now().format("%Y%m%d%H%M%S").to_string();
    let tmp = parent.join(format!(".aether-extract-{ts}"));
    progress(0.25, "Extrayendo archivos de forma segura…");
    let res = safe_extract_archive(&info.path, info.format, &tmp);
    if let Err(e) = res {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let payload = unwrap_single_root(&tmp);
    fs::rename(&payload, &dest)?;
    if tmp.exists() && tmp != dest {
        let _ = fs::remove_dir_all(&tmp);
    }
    progress(1.0, "Extracción completada");
    Ok(dest)
}

/// Cleanly uninstall a registered application (or unregistered directory path).
pub fn uninstall_app(slug: &str, registry: &Registry, remove_snapshots: bool) -> Result<()> {
    let home = xdg::home_dir();
    let existing = registry.get_app(slug)?;

    let (install_dir, desktop_path, bin_symlink, old_ver) = if let Some(app) = existing {
        (
            app.install_dir,
            app.desktop_path,
            app.bin_symlink,
            Some(app.version),
        )
    } else {
        let (dir_opt, desk_opt) = xdg::find_existing_install(slug, None, None);
        let dir = dir_opt.ok_or_else(|| AetherError::AppNotRegistered(slug.to_string()))?;
        (
            dir,
            desk_opt.unwrap_or_else(|| xdg::desktop_dir().join(format!("{slug}.desktop"))),
            xdg::bin_dir().join(slug),
            None,
        )
    };

    if !install_dir.starts_with(&home) {
        return Err(AetherError::UnsafeDeletePath(install_dir));
    }
    if install_dir.is_dir() {
        fs::remove_dir_all(&install_dir)?;
    }
    if bin_symlink.exists() || bin_symlink.is_symlink() {
        let _ = fs::remove_file(&bin_symlink);
    }
    if desktop_path.is_file() {
        let _ = fs::remove_file(&desktop_path);
    }

    if remove_snapshots {
        let snaps = registry.delete_snapshots_for_slug(slug)?;
        for s in snaps {
            if s.snapshot_dir.starts_with(&home) && s.snapshot_dir.exists() {
                let _ = fs::remove_dir_all(&s.snapshot_dir);
            }
        }
    }

    registry.delete_app(slug)?;
    registry.record_history(slug, "uninstall", old_ver.as_deref(), None)?;
    xdg::refresh_desktop_database();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_safe_rel_path_blocks_traversal() {
        assert!(validate_safe_rel_path(Path::new("app/bin/tool")).is_ok());
        assert!(validate_safe_rel_path(Path::new("./app/bin/tool")).is_ok());
        assert!(validate_safe_rel_path(Path::new("../etc/passwd")).is_err());
        assert!(validate_safe_rel_path(Path::new("app/../../evil")).is_err());
        assert!(validate_safe_rel_path(Path::new("/etc/passwd")).is_err());
    }

    enum Entry<'a> {
        File(&'a str, &'a str),
        Symlink(&'a str, &'a str),
        HardLink(&'a str, &'a str),
    }

    /// Unpack `entries` into `<tmp>/dest` and return the guard, `dest` and the result.
    fn unpack(entries: &[Entry]) -> (tempfile::TempDir, PathBuf, Result<()>) {
        let mut builder = tar::Builder::new(Vec::new());
        for entry in entries {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(0);
            match entry {
                Entry::File(path, content) => {
                    header.set_size(content.len() as u64);
                    builder
                        .append_data(&mut header, path, content.as_bytes())
                        .unwrap();
                }
                Entry::Symlink(path, target) => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    builder.append_link(&mut header, path, target).unwrap();
                }
                Entry::HardLink(path, target) => {
                    header.set_entry_type(tar::EntryType::Link);
                    builder.append_link(&mut header, path, target).unwrap();
                }
            }
        }
        let data = builder.into_inner().unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        let result = safe_unpack_tar(data.as_slice(), &dest);
        (tmp, dest, result)
    }

    #[test]
    fn test_unpack_blocks_write_through_chained_symlinks() {
        let (tmp, _, result) = unpack(&[
            Entry::Symlink("a/b/up", "../.."),
            Entry::Symlink("out", "a/b/up/.."),
            Entry::File("out/evil.txt", "x"),
        ]);
        assert!(matches!(result, Err(AetherError::UnsafePath(_))));
        assert!(!tmp.path().join("evil.txt").exists());
    }

    #[test]
    fn test_unpack_blocks_links_that_end_outside() {
        // The first link only escapes once the second one exists.
        let (_tmp, _, result) = unpack(&[
            Entry::Symlink("out", "a/b/up/.."),
            Entry::Symlink("a/b/up", "../.."),
        ]);
        assert!(matches!(result, Err(AetherError::UnsafePath(_))));

        // A hard link to a symlink moves it to a place where its target means something else.
        let (_tmp, _, result) = unpack(&[
            Entry::Symlink("a/b/up", "../.."),
            Entry::HardLink("up", "a/b/up"),
        ]);
        assert!(matches!(result, Err(AetherError::UnsafePath(_))));
    }

    #[test]
    fn test_unpack_keeps_links_inside_the_package() {
        let (_tmp, dest, result) = unpack(&[
            Entry::File("app/lib/libfoo.so.1", "lib"),
            Entry::Symlink("app/lib/libfoo.so", "libfoo.so.1"),
            Entry::Symlink("app/bin/foo", "../lib/libfoo.so"),
            Entry::Symlink("app/current", "lib"),
            Entry::File("app/current/extra.txt", "extra"),
        ]);
        result.unwrap();
        assert_eq!(fs::read_to_string(dest.join("app/bin/foo")).unwrap(), "lib");
        assert_eq!(
            fs::read_to_string(dest.join("app/lib/extra.txt")).unwrap(),
            "extra"
        );
    }
}
