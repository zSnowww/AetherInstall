use crate::model::VersionRelation;
use regex::Regex;
use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use walkdir::WalkDir;

const ARCHIVE_EXTS: &[&str] = &[
    ".tar.gz",
    ".tar.xz",
    ".tar.zst",
    ".tar.bz2",
    ".tgz",
    ".txz",
    ".tzst",
    ".tbz2",
    ".tar",
    ".zip",
    ".appimage",
];

pub fn strip_archive_ext(filename: &str) -> String {
    let low = filename.to_lowercase();
    for ext in ARCHIVE_EXTS {
        if low.ends_with(ext) {
            return filename[..filename.len() - ext.len()].to_string();
        }
    }
    Path::new(filename)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| filename.to_string())
}

fn suffix_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:[-_](?:v?\d[\d.\-+a-z]*|linux|x86_64|amd64|x64|arm64|aarch64))+$")
            .unwrap()
    })
}

fn non_alnum_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^a-zA-Z0-9]+").unwrap())
}

fn semver_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"v?(\d+\.\d+(?:\.\d+)?(?:[-+][0-9A-Za-z.]+)?)").unwrap())
}

pub fn make_slug(raw: &str) -> String {
    let stripped = suffix_regex().replace(raw, "");
    let slug = non_alnum_regex()
        .replace_all(&stripped, "-")
        .trim_matches('-')
        .to_lowercase();
    if slug.is_empty() {
        "custom-app".to_string()
    } else {
        slug
    }
}

pub fn pretty_name(raw: &str) -> String {
    let stripped = suffix_regex().replace(raw, "");
    let spaced = stripped.replace(['-', '_'], " ");
    let trimmed = spaced.trim();
    if trimmed.is_empty() {
        return raw.to_string();
    }
    trimmed
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => {
                    let rest: String = chars.collect();
                    if rest.chars().any(|c| c.is_uppercase()) {
                        word.to_string()
                    } else {
                        format!("{}{}", first.to_uppercase(), rest)
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_semver_str(text: &str) -> Option<String> {
    semver_regex()
        .captures(text)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string())
}

pub fn read_version_from_json_text(text: &str, filename_hint: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(text).ok()?;
    let obj = val.as_object()?;
    let keys: &[&str] = if filename_hint.to_lowercase().contains("product.json") {
        &["ideVersion", "appVersion", "version", "release"]
    } else {
        &["version", "ideVersion", "appVersion", "release"]
    };
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(|v| v.as_str())
            && let Some(ver) = parse_semver_str(s)
        {
            return Some(ver);
        }
    }
    None
}

pub fn extract_version_from_dir(app_dir: &Path) -> Option<String> {
    if !app_dir.is_dir() {
        return None;
    }

    for receipt in [".aether-install.json", ".gokko-install.json"] {
        let p = app_dir.join(receipt);
        if p.is_file()
            && let Ok(txt) = fs::read_to_string(&p)
            && let Some(v) = read_version_from_json_text(&txt, receipt)
        {
            return Some(v);
        }
    }

    for rel in [
        "resources/app/product.json",
        "resources/app/package.json",
        "product.json",
        "package.json",
    ] {
        let p = app_dir.join(rel);
        if p.is_file()
            && let Ok(txt) = fs::read_to_string(&p)
            && let Some(v) = read_version_from_json_text(&txt, rel)
        {
            return Some(v);
        }
    }

    for rel in ["VERSION", "version.txt", "version"] {
        let p = app_dir.join(rel);
        if p.is_file()
            && let Ok(txt) = fs::read_to_string(&p)
        {
            let head: String = txt.chars().take(256).collect();
            if let Some(v) = parse_semver_str(&head) {
                return Some(v);
            }
        }
    }

    None
}

/// Detect whether a file is an AppImage Type 2 binary (checks ELF + "AI\x02" magic at offset 8).
pub fn is_appimage_binary(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut head = [0u8; 12];
    let Ok(n) = f.read(&mut head) else {
        return false;
    };
    n >= 11 && &head[0..4] == b"\x7fELF" && head[8] == b'A' && head[9] == b'I' && head[10] == 2
}

/// Probe embedded `.desktop`, AppStream metainfo, or Electron `package.json` inside an AppImage.
pub fn extract_appimage_version(appimage_path: &Path) -> Option<String> {
    if !appimage_path.is_file() || !is_appimage_binary(appimage_path) {
        return None;
    }

    let tmp_name = format!(
        "aether-appimage-ver-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp = std::env::temp_dir().join(tmp_name);
    fs::create_dir_all(&tmp).ok()?;

    let mut found: Option<String> = None;

    for pattern in [
        "*.desktop",
        "usr/share/applications/*.desktop",
        "usr/share/metainfo/*.xml",
        "resources/app/package.json",
    ] {
        let _ = Command::new(appimage_path)
            .args(["--appimage-extract", pattern])
            .current_dir(&tmp)
            .env("APPIMAGE_EXTRACT_AND_RUN", "0")
            .output();

        let sq = tmp.join("squashfs-root");
        if !sq.is_dir() {
            continue;
        }

        for entry in WalkDir::new(&sq).max_depth(4).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.path();
            let bn = p
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let Ok(txt) = fs::read_to_string(p) else {
                continue;
            };
            if bn.ends_with(".desktop") {
                for line in txt.lines() {
                    if let Some(val) = line.strip_prefix("X-AppImage-Version=")
                        && let Some(v) = parse_semver_str(val)
                    {
                        found = Some(v);
                        break;
                    }
                }
            } else if bn.ends_with(".xml") {
                if let Some(idx) = txt.find("<release") {
                    let slice = &txt[idx..txt.len().min(idx + 200)];
                    if let Some(vidx) = slice.find("version=\"") {
                        let rest = &slice[vidx + 9..];
                        if let Some(end) = rest.find('"')
                            && let Some(v) = parse_semver_str(&rest[..end])
                        {
                            found = Some(v);
                        }
                    }
                }
            } else if bn == "package.json" {
                found = read_version_from_json_text(&txt, "package.json");
            }

            if found.is_some() {
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }

    let _ = fs::remove_dir_all(&tmp);
    found
}

fn version_key(v: &str) -> Option<(Vec<u64>, bool, String)> {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    if clean.is_empty() {
        return None;
    }
    let core_and_pre = clean.split('+').next().unwrap_or(clean);
    let mut parts = core_and_pre.splitn(2, '-');
    let core = parts.next().unwrap_or("");
    let pre = parts.next().unwrap_or("");

    let mut nums = Vec::new();
    for seg in core.split('.') {
        if let Ok(n) = seg.parse::<u64>() {
            nums.push(n);
        } else {
            return None;
        }
    }
    if nums.is_empty() {
        return None;
    }
    while nums.len() < 3 {
        nums.push(0);
    }
    // Stable release (pre.is_empty() == true) sorts higher than prerelease (false)
    Some((nums, pre.is_empty(), pre.to_string()))
}

pub fn compare_versions(old: Option<&str>, new: Option<&str>) -> VersionRelation {
    let (Some(o), Some(n)) = (old, new) else {
        return VersionRelation::Unknown;
    };
    let (Some(ko), Some(kn)) = (version_key(o), version_key(n)) else {
        return if o == n {
            VersionRelation::Same
        } else {
            VersionRelation::Unknown
        };
    };

    match kn.cmp(&ko) {
        Ordering::Greater => VersionRelation::Update,
        Ordering::Equal => VersionRelation::Same,
        Ordering::Less => VersionRelation::Downgrade,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_slug_and_pretty_name() {
        assert_eq!(
            make_slug("Antigravity-IDE-v2.7.0-linux-x64"),
            "antigravity-ide"
        );
        assert_eq!(
            pretty_name("Antigravity-IDE-v2.7.0-linux-x64"),
            "Antigravity IDE"
        );
        assert_eq!(make_slug("cursor_0.44.11_x86_64"), "cursor");
    }

    #[test]
    fn test_compare_versions() {
        assert_eq!(
            compare_versions(Some("2.6.0"), Some("2.7.0")),
            VersionRelation::Update
        );
        assert_eq!(
            compare_versions(Some("2.7.0"), Some("2.7.0")),
            VersionRelation::Same
        );
        assert_eq!(
            compare_versions(Some("2.7.0"), Some("2.6.9")),
            VersionRelation::Downgrade
        );
        assert_eq!(
            compare_versions(Some("1.0.0-beta.1"), Some("1.0.0")),
            VersionRelation::Update
        );
        assert_eq!(
            compare_versions(None, Some("1.0.0")),
            VersionRelation::Unknown
        );
    }

    #[test]
    fn test_product_json_version_priority() {
        let json = r#"{"version": "1.99.0", "ideVersion": "2.7.0"}"#;
        assert_eq!(
            read_version_from_json_text(json, "resources/app/product.json").as_deref(),
            Some("2.7.0")
        );
    }
}
