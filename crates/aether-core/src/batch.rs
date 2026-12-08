use crate::db::Registry;
use crate::error::{AetherError, Result};
use crate::github::{resolve_latest_github_asset, verify_remote_sha256};
use crate::inspector::{compute_file_sha256, inspect_package};
use crate::installer::install_or_update;
use crate::model::{ArchiveFormat, VersionRelation};
use crate::xdg;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub exported_at: Option<String>,
    pub packages: Vec<BundlePackageSpec>,
}

fn default_schema_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundlePackageSpec {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub github: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

impl BundlePackageSpec {
    pub fn display_label(&self) -> String {
        if let Some(n) = &self.name
            && !n.trim().is_empty()
        {
            return n.clone();
        }
        if let Some(p) = &self.path {
            return Path::new(p)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.clone());
        }
        if let Some(g) = &self.github {
            return format!("github:{g}");
        }
        if let Some(u) = &self.url {
            return u
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(u)
                .to_string();
        }
        "paquete".to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchOutcomeKind {
    Installed,
    Updated,
    SkippedSame,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemResult {
    pub label: String,
    pub slug: Option<String>,
    pub version: Option<String>,
    pub outcome: BatchOutcomeKind,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchSummary {
    pub total: usize,
    pub installed: usize,
    pub updated: usize,
    pub skipped: usize,
    pub failed: usize,
    pub items: Vec<BatchItemResult>,
}

#[derive(Debug, Clone)]
pub struct BatchProgress {
    pub index: usize,
    pub total: usize,
    pub label: String,
    pub message: String,
    pub fraction: f64,
}

pub type BatchProgressCb<'a> = &'a mut dyn FnMut(&BatchProgress);

/// Export all currently registered apps into a portable JSON bundle manifest.
pub fn export_bundle(registry: &Registry, out_path: &Path) -> Result<BundleManifest> {
    let apps = registry.list_apps()?;
    let packages = apps
        .into_iter()
        .map(|app| BundlePackageSpec {
            name: Some(app.title),
            path: None,
            url: None,
            github: app.github_repo,
            version: Some(app.version),
        })
        .collect();

    let manifest = BundleManifest {
        schema_version: 1,
        exported_at: Some(Utc::now().to_rfc3339()),
        packages,
    };

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(out_path, serde_json::to_string_pretty(&manifest)?)?;
    Ok(manifest)
}

/// Load a batch manifest from `.json` or a plain newline-separated `.txt` list.
///
/// Plain `.txt` lines support:
/// - local paths (`/path/to/app.tar.gz` or `~/Downloads/foo.AppImage`)
/// - HTTPS URLs (`https://.../app.tar.gz`)
/// - GitHub repos (`github:owner/repo`)
pub fn load_bundle(path: &Path) -> Result<BundleManifest> {
    if !path.is_file() {
        return Err(AetherError::NotFound(path.to_path_buf()));
    }
    let raw = fs::read_to_string(path)?;
    let trimmed = raw.trim();

    if trimmed.starts_with('{') || path.extension().and_then(|e| e.to_str()) == Some("json") {
        let manifest: BundleManifest = serde_json::from_str(trimmed)?;
        return Ok(manifest);
    }

    let mut packages = Vec::new();
    for line in raw.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if let Some(repo) = l.strip_prefix("github:") {
            packages.push(BundlePackageSpec {
                name: None,
                path: None,
                url: None,
                github: Some(repo.trim().to_string()),
                version: None,
            });
        } else if l.starts_with("https://") || l.starts_with("http://") {
            packages.push(BundlePackageSpec {
                name: None,
                path: None,
                url: Some(l.to_string()),
                github: None,
                version: None,
            });
        } else {
            packages.push(BundlePackageSpec {
                name: None,
                path: Some(l.to_string()),
                url: None,
                github: None,
                version: None,
            });
        }
    }

    Ok(BundleManifest {
        schema_version: 1,
        exported_at: None,
        packages,
    })
}

/// Build a batch manifest from a list of local package files and/or directories containing packages.
pub fn bundle_from_paths(paths: &[PathBuf]) -> Result<BundleManifest> {
    let mut packages = Vec::new();
    for p in paths {
        if p.is_dir() {
            let mut entries: Vec<PathBuf> = fs::read_dir(p)?
                .flatten()
                .map(|e| e.path())
                .filter(|child| {
                    child.is_file()
                        && child
                            .file_name()
                            .and_then(|n| n.to_str())
                            .and_then(ArchiveFormat::from_filename)
                            .is_some()
                })
                .collect();
            entries.sort();
            for child in entries {
                packages.push(BundlePackageSpec {
                    name: None,
                    path: Some(child.to_string_lossy().into_owned()),
                    url: None,
                    github: None,
                    version: None,
                });
            }
        } else if p.is_file() {
            packages.push(BundlePackageSpec {
                name: None,
                path: Some(p.to_string_lossy().into_owned()),
                url: None,
                github: None,
                version: None,
            });
        } else {
            return Err(AetherError::NotFound(p.clone()));
        }
    }
    Ok(BundleManifest {
        schema_version: 1,
        exported_at: None,
        packages,
    })
}

fn expand_path(raw: &str, base_dir: Option<&Path>) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        xdg::home_dir().join(rest)
    } else {
        let p = PathBuf::from(raw);
        if p.is_relative()
            && let Some(base) = base_dir
        {
            base.join(p)
        } else {
            p
        }
    }
}

pub fn download_to_cache(url: &str, filename_hint: Option<&str>) -> Result<PathBuf> {
    let dl_dir = xdg::state_dir().join("downloads");
    fs::create_dir_all(&dl_dir)?;

    let raw_name = filename_hint
        .map(str::to_string)
        .or_else(|| {
            url.split('?')
                .next()
                .and_then(|u| u.rsplit('/').next())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("package-{}.tar.gz", Utc::now().timestamp()));

    let safe_name: String = raw_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dest = dl_dir.join(safe_name);

    let mut resp = ureq::get(url)
        .header(
            "User-Agent",
            "AetherInstall/0.1.0 (+https://github.com/zSnowww/AetherInstall)",
        )
        .call()
        .map_err(|e| AetherError::Network(e.to_string()))?;

    let mut reader = resp.body_mut().as_reader();
    let mut out = File::create(&dest)?;
    io::copy(&mut reader, &mut out)?;
    Ok(dest)
}

#[derive(Debug, Clone)]
pub struct DownloadedRemote {
    pub local_path: PathBuf,
    pub github_repo: Option<String>,
    pub sha256_verified: bool,
}

/// Download a package from either `github:owner/repo` / `owner/repo` or a direct `https://` URL.
/// Verifies SHA-256 automatically when the GitHub release includes a `SHA256SUMS` / `.sha256` asset.
pub fn download_from_remote(source: &str) -> Result<DownloadedRemote> {
    let trimmed = source.trim();
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        let local_path = download_to_cache(trimmed, None)?;
        return Ok(DownloadedRemote {
            local_path,
            github_repo: None,
            sha256_verified: false,
        });
    }

    let repo = trimmed
        .strip_prefix("github:")
        .or_else(|| trimmed.strip_prefix("https://github.com/"))
        .unwrap_or(trimmed)
        .trim_matches('/');

    let asset = resolve_latest_github_asset(repo)?;
    let local_path = download_to_cache(&asset.asset_url, Some(&asset.asset_name))?;

    let mut sha256_verified = false;
    if let Some(csum_url) = &asset.checksum_url {
        let actual = compute_file_sha256(&local_path)?;
        match verify_remote_sha256(csum_url, &asset.asset_name, &actual) {
            Ok(Some(true)) => sha256_verified = true,
            Ok(_) => {}
            Err(e) => {
                let _ = fs::remove_file(&local_path);
                return Err(e);
            }
        }
    }

    Ok(DownloadedRemote {
        local_path,
        github_repo: Some(repo.to_string()),
        sha256_verified,
    })
}

/// Execute a batch install from a `BundleManifest`, continuing cleanly even if individual items fail.
pub fn run_batch_install(
    manifest: &BundleManifest,
    base_dir: Option<&Path>,
    registry: &Registry,
    force: bool,
    progress: BatchProgressCb<'_>,
) -> BatchSummary {
    let total = manifest.packages.len();
    let mut summary = BatchSummary {
        total,
        installed: 0,
        updated: 0,
        skipped: 0,
        failed: 0,
        items: Vec::with_capacity(total),
    };

    for (idx, spec) in manifest.packages.iter().enumerate() {
        let label = spec.display_label();
        let base_frac = if total == 0 {
            1.0
        } else {
            idx as f64 / total as f64
        };
        let step_span = if total == 0 { 1.0 } else { 1.0 / total as f64 };

        progress(&BatchProgress {
            index: idx + 1,
            total,
            label: label.clone(),
            message: format!("[{}/{}] Resolviendo {}…", idx + 1, total, label),
            fraction: base_frac,
        });

        let item_res =
            process_single_spec(spec, base_dir, registry, force, &mut |sub_frac, msg| {
                progress(&BatchProgress {
                    index: idx + 1,
                    total,
                    label: label.clone(),
                    message: format!("[{}/{}] {}: {}", idx + 1, total, label, msg),
                    fraction: (base_frac + sub_frac.clamp(0.0, 1.0) * step_span).min(1.0),
                });
            });

        match item_res.outcome {
            BatchOutcomeKind::Installed => summary.installed += 1,
            BatchOutcomeKind::Updated => summary.updated += 1,
            BatchOutcomeKind::SkippedSame => summary.skipped += 1,
            BatchOutcomeKind::Failed => summary.failed += 1,
        }
        summary.items.push(item_res);
    }

    progress(&BatchProgress {
        index: total,
        total,
        label: "Completado".to_string(),
        message: format!(
            "Lote finalizado: {} instaladas, {} actualizadas, {} omitidas, {} errores",
            summary.installed, summary.updated, summary.skipped, summary.failed
        ),
        fraction: 1.0,
    });

    summary
}

fn process_single_spec(
    spec: &BundlePackageSpec,
    base_dir: Option<&Path>,
    registry: &Registry,
    force: bool,
    sub_progress: &mut dyn FnMut(f64, &str),
) -> BatchItemResult {
    let label = spec.display_label();

    let (local_path, linked_github) = if let Some(raw_p) = &spec.path {
        (expand_path(raw_p, base_dir), spec.github.clone())
    } else if let Some(repo) = &spec.github {
        sub_progress(0.10, "Consultando GitHub Releases…");
        match resolve_latest_github_asset(repo) {
            Ok(asset) => {
                sub_progress(0.25, &format!("Descargando {}…", asset.asset_name));
                match download_to_cache(&asset.asset_url, Some(&asset.asset_name)) {
                    Ok(p) => (p, Some(repo.clone())),
                    Err(e) => {
                        return BatchItemResult {
                            label,
                            slug: None,
                            version: None,
                            outcome: BatchOutcomeKind::Failed,
                            message: format!("Error descargando desde GitHub: {e}"),
                        };
                    }
                }
            }
            Err(e) => {
                return BatchItemResult {
                    label,
                    slug: None,
                    version: None,
                    outcome: BatchOutcomeKind::Failed,
                    message: e.to_string(),
                };
            }
        }
    } else if let Some(url) = &spec.url {
        sub_progress(0.20, "Descargando paquete…");
        match download_to_cache(url, None) {
            Ok(p) => (p, spec.github.clone()),
            Err(e) => {
                return BatchItemResult {
                    label,
                    slug: None,
                    version: None,
                    outcome: BatchOutcomeKind::Failed,
                    message: format!("Error descargando URL: {e}"),
                };
            }
        }
    } else {
        return BatchItemResult {
            label,
            slug: None,
            version: None,
            outcome: BatchOutcomeKind::Failed,
            message: "Entrada sin origen (define `path`, `url` o `github`)".to_string(),
        };
    };

    sub_progress(0.45, "Inspeccionando paquete…");
    let info = match inspect_package(&local_path, Some(registry)) {
        Ok(i) => i,
        Err(e) => {
            return BatchItemResult {
                label,
                slug: None,
                version: None,
                outcome: BatchOutcomeKind::Failed,
                message: e.to_string(),
            };
        }
    };

    if !info.kind.is_installable() {
        return BatchItemResult {
            label: info.title,
            slug: Some(info.slug),
            version: info.new_version,
            outcome: BatchOutcomeKind::Failed,
            message: format!("No es una app ejecutable ({:?})", info.kind),
        };
    }

    if !force && info.installed && info.relation == VersionRelation::Same {
        return BatchItemResult {
            label: info.title,
            slug: Some(info.slug),
            version: info.old_version.or(info.new_version),
            outcome: BatchOutcomeKind::SkippedSame,
            message: "Ya instalada en la misma versión".to_string(),
        };
    }

    let was_installed = info.installed;
    match install_or_update(&info, registry, &mut |f, msg| {
        sub_progress(0.50 + f * 0.50, msg);
    }) {
        Ok(res) => {
            if let Some(repo) = linked_github {
                let _ = registry.set_github_repo(&res.app.slug, Some(&repo));
            }
            BatchItemResult {
                label: res.app.title,
                slug: Some(res.app.slug),
                version: Some(res.app.version.clone()),
                outcome: if was_installed {
                    BatchOutcomeKind::Updated
                } else {
                    BatchOutcomeKind::Installed
                },
                message: if was_installed {
                    format!("Actualizada a v{}", res.app.version)
                } else {
                    format!("Instalada v{}", res.app.version)
                },
            }
        }
        Err(e) => BatchItemResult {
            label: info.title,
            slug: Some(info.slug),
            version: info.new_version,
            outcome: BatchOutcomeKind::Failed,
            message: e.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_txt_and_json_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let txt_path = dir.path().join("apps.txt");
        fs::write(
            &txt_path,
            "# My Linux apps\n\
             /tmp/demo.tar.gz\n\
             github:BurntSushi/ripgrep\n\
             https://example.com/tool.AppImage\n",
        )
        .unwrap();

        let m = load_bundle(&txt_path).unwrap();
        assert_eq!(m.packages.len(), 3);
        assert_eq!(m.packages[0].path.as_deref(), Some("/tmp/demo.tar.gz"));
        assert_eq!(m.packages[1].github.as_deref(), Some("BurntSushi/ripgrep"));
        assert_eq!(
            m.packages[2].url.as_deref(),
            Some("https://example.com/tool.AppImage")
        );

        let json_path = dir.path().join("bundle.json");
        let reg = Registry::open_in_memory().unwrap();
        let exported = export_bundle(&reg, &json_path).unwrap();
        assert_eq!(exported.schema_version, 1);
        assert!(load_bundle(&json_path).is_ok());
    }
}
