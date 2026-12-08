use crate::error::{AetherError, Result};
use crate::model::{InstalledApp, UpdateCheckResult};
use crate::version::{compare_versions, parse_semver_str};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

fn score_linux_asset(name: &str) -> i32 {
    let low = name.to_lowercase();
    let supported_ext = low.ends_with(".tar.gz")
        || low.ends_with(".tgz")
        || low.ends_with(".tar.xz")
        || low.ends_with(".tar.zst")
        || low.ends_with(".appimage")
        || low.ends_with(".zip");
    if !supported_ext {
        return -1000;
    }
    if low.contains("darwin")
        || low.contains("macos")
        || low.contains("win32")
        || low.contains("windows")
        || low.ends_with(".dmg")
        || low.ends_with(".exe")
    {
        return -1000;
    }

    let mut score = 0;
    if low.contains("linux") {
        score += 40;
    }
    if low.contains("x86_64") || low.contains("amd64") || low.contains("x64") {
        score += 35;
    }
    if low.contains("arm64") || low.contains("aarch64") {
        score -= 30;
    }
    if low.ends_with(".appimage") {
        score += 20;
    } else if low.ends_with(".tar.gz") || low.ends_with(".tar.xz") || low.ends_with(".tar.zst") {
        score += 18;
    }
    score
}

#[derive(Debug, Clone)]
pub struct ResolvedReleaseAsset {
    pub version: String,
    pub release_url: String,
    pub asset_name: String,
    pub asset_url: String,
}

/// Fetch the latest GitHub release for `owner/repo` and pick the best Linux asset.
pub fn resolve_latest_github_asset(repo: &str) -> Result<ResolvedReleaseAsset> {
    let clean_repo = repo.trim();
    if !clean_repo.contains('/') {
        return Err(AetherError::Other(format!(
            "Repositorio GitHub inválido '{clean_repo}' (usa formato owner/repo)"
        )));
    }
    let url = format!("https://api.github.com/repos/{clean_repo}/releases/latest");
    let mut response = ureq::get(&url)
        .header(
            "User-Agent",
            "AetherInstall/0.1.0 (+https://github.com/zSnowww/AetherInstall)",
        )
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| AetherError::Network(e.to_string()))?;

    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| AetherError::Network(e.to_string()))?;
    let release: GitHubRelease = serde_json::from_str(&body)?;
    let version = parse_semver_str(&release.tag_name).unwrap_or_else(|| release.tag_name.clone());

    let best = release
        .assets
        .into_iter()
        .map(|a| (score_linux_asset(&a.name), a))
        .filter(|(score, _)| *score > 0)
        .max_by_key(|(score, _)| *score)
        .map(|(_, a)| a)
        .ok_or_else(|| {
            AetherError::Network(format!(
                "No se encontró un asset Linux compatible (.tar.*, .AppImage, .zip) en {clean_repo}"
            ))
        })?;

    Ok(ResolvedReleaseAsset {
        version,
        release_url: release.html_url,
        asset_name: best.name,
        asset_url: best.browser_download_url,
    })
}

/// Check GitHub Releases API (`owner/repo`) for a newer version of an installed app.
pub fn check_github_update(app: &InstalledApp) -> Result<UpdateCheckResult> {
    let repo = app
        .github_repo
        .as_deref()
        .map(str::trim)
        .filter(|s| s.contains('/'))
        .ok_or_else(|| {
            AetherError::Other(format!(
                "La app '{}' no tiene un repositorio GitHub asociado (usa owner/repo)",
                app.slug
            ))
        })?;

    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let mut response = ureq::get(&url)
        .header(
            "User-Agent",
            "AetherInstall/0.1.0 (+https://github.com/zSnowww/AetherInstall)",
        )
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| AetherError::Network(e.to_string()))?;

    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| AetherError::Network(e.to_string()))?;
    let release: GitHubRelease = serde_json::from_str(&body)?;

    let latest_version =
        parse_semver_str(&release.tag_name).unwrap_or_else(|| release.tag_name.clone());
    let relation = compare_versions(Some(&app.version), Some(&latest_version));

    let best_asset = release
        .assets
        .into_iter()
        .map(|a| (score_linux_asset(&a.name), a))
        .filter(|(score, _)| *score > 0)
        .max_by_key(|(score, _)| *score)
        .map(|(_, a)| a);

    Ok(UpdateCheckResult {
        slug: app.slug.clone(),
        github_repo: repo.to_string(),
        current_version: app.version.clone(),
        latest_version,
        relation,
        release_url: release.html_url,
        asset_name: best_asset.as_ref().map(|a| a.name.clone()),
        asset_url: best_asset.map(|a| a.browser_download_url),
    })
}
