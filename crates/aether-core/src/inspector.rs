use crate::db::Registry;
use crate::error::{AetherError, Result};
use crate::model::{ArchiveFormat, PackageInspection, PackageKind, VersionRelation};
use crate::version::{
    compare_versions, extract_appimage_version, extract_version_from_dir, make_slug,
    parse_semver_str, pretty_name, read_version_from_json_text, strip_archive_ext,
};
use crate::xdg;
use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Component, Path};
use xz2::read::XzDecoder;
use zstd::stream::read::Decoder as ZstdDecoder;

pub const SKIP_BIN_PATTERNS: &[&str] = &[
    "chrome-sandbox",
    "chrome_crashpad",
    "crashpad",
    "nacl_helper",
    "xdg-open",
    "xdg-settings",
    "uninstall",
    "update-mime",
    "libffmpeg",
    ".so",
    ".dll",
    ".node",
    ".pak",
    ".dat",
    ".asar",
    ".json",
    ".txt",
    ".md",
    ".png",
    ".svg",
    ".jpg",
    ".webp",
    ".css",
    ".js",
    ".html",
    ".desktop",
];

const BUILD_SCRIPT_NAMES: &[&str] = &[
    "install.sh",
    "setup.sh",
    "configure",
    "makefile",
    "pkgbuild",
    "cmakelists.txt",
    "cargo.toml",
    "meson.build",
];

struct ScanAccumulator {
    slug: String,
    entry_count: usize,
    exec_candidates: Vec<(i32, String)>,
    scripts: Vec<String>,
    meta_blobs: Vec<(u8, String, String)>,
    security_warnings: Vec<String>,
}

impl ScanAccumulator {
    fn new(slug: String) -> Self {
        Self {
            slug,
            entry_count: 0,
            exec_candidates: Vec::new(),
            scripts: Vec::new(),
            meta_blobs: Vec::new(),
            security_warnings: Vec::new(),
        }
    }

    fn check_path_safety(&mut self, raw_path: &Path) {
        for comp in raw_path.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    if self.security_warnings.len() < 10 {
                        self.security_warnings.push(format!(
                            "Ruta potencialmente insegura bloqueada: {}",
                            raw_path.display()
                        ));
                    }
                    break;
                }
                _ => {}
            }
        }
    }

    fn metadata_priority(norm_path: &str, bn_low: &str, depth: usize) -> Option<u8> {
        let low = norm_path.to_lowercase();
        if low.ends_with("resources/app/product.json") {
            Some(0)
        } else if low.ends_with("resources/app/package.json") {
            Some(1)
        } else if bn_low == "product.json" && depth <= 2 {
            Some(2)
        } else if bn_low == "package.json" && depth <= 2 {
            Some(3)
        } else if (bn_low == "version" || bn_low == "version.txt") && depth <= 2 {
            Some(4)
        } else {
            None
        }
    }

    fn record_entry<R: Read>(
        &mut self,
        raw_path: &Path,
        is_file: bool,
        mode: u32,
        size: u64,
        reader: Option<&mut R>,
    ) {
        self.check_path_safety(raw_path);
        let raw_str = raw_path.to_string_lossy();
        let name = raw_str.trim_start_matches("./").trim_start_matches('/');
        if name.is_empty() {
            return;
        }
        self.entry_count += 1;

        let low = name.to_lowercase();
        let bn = Path::new(name)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bn_low = bn.to_lowercase();
        let depth = name.matches('/').count();

        if depth <= 2 && BUILD_SCRIPT_NAMES.contains(&bn_low.as_str()) {
            self.scripts.push(name.to_string());
        }

        if !is_file {
            return;
        }

        if let Some(prio) = Self::metadata_priority(name, &bn_low, depth)
            && size <= 512 * 1024
            && let Some(r) = reader
        {
            let mut buf = Vec::with_capacity((size as usize).min(65536));
            if r.take(65536).read_to_end(&mut buf).is_ok() {
                let text = String::from_utf8_lossy(&buf).into_owned();
                self.meta_blobs.push((prio, name.to_string(), text));
            }
        }

        if (mode & 0o111) != 0 && depth <= 3 {
            let skip = SKIP_BIN_PATTERNS.iter().any(|p| bn_low.contains(p));
            if !skip {
                let mut score = 0;
                if bn_low == self.slug || bn_low.contains(&self.slug) {
                    score += 50;
                }
                if format!("/{low}").contains("/bin/") {
                    score += 25;
                }
                if depth <= 1 {
                    score += 20;
                }
                if bn_low.ends_with(".sh") {
                    score -= 10;
                }
                self.exec_candidates.push((score, name.to_string()));
            }
        }
    }
}

fn scan_tar_reader<R: Read>(reader: R, acc: &mut ScanAccumulator) -> Result<()> {
    let mut archive = tar::Archive::new(reader);
    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let raw_path = entry.path()?.into_owned();
        let entry_type = entry.header().entry_type();
        let is_file = entry_type.is_file();
        let mode = entry.header().mode().unwrap_or(0);
        let size = entry.header().size().unwrap_or(0);

        if entry_type.is_symlink()
            && let Ok(Some(target)) = entry.link_name()
            && (target.is_absolute()
                || target
                    .components()
                    .any(|c| matches!(c, Component::ParentDir)))
        {
            // Relative parent symlinks inside bundles (e.g., ../lib/foo.so) are common;
            // only flag absolute symlinks pointing outside user space.
            if target.is_absolute() && acc.security_warnings.len() < 10 {
                acc.security_warnings.push(format!(
                    "Symlink absoluto detectado: {} -> {}",
                    raw_path.display(),
                    target.display()
                ));
            }
        }

        acc.record_entry(&raw_path, is_file, mode, size, Some(&mut entry));
    }
    Ok(())
}

fn scan_zip_file(path: &Path, acc: &mut ScanAccumulator) -> Result<()> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?;
        let raw_path = Path::new(name.as_ref()).to_path_buf();
        let is_file = entry.is_file();
        let mode = entry.unix_mode().unwrap_or(0o644);
        let size = entry.size();
        acc.record_entry(&raw_path, is_file, mode, size, Some(&mut entry));
    }
    Ok(())
}

pub fn compute_file_sha256(path: &Path) -> Result<String> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// Inspect a `.tar.*`, `.zip`, or `.AppImage` package in a single decompression pass.
pub fn inspect_package(path: &Path, registry: Option<&Registry>) -> Result<PackageInspection> {
    if !path.is_file() {
        return Err(AetherError::NotFound(path.to_path_buf()));
    }
    let abs_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let filename = abs_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "package".to_string());

    let format = ArchiveFormat::from_filename(&filename)
        .ok_or_else(|| AetherError::UnsupportedFormat(filename.clone()))?;

    let base = strip_archive_ext(&filename);
    let slug = make_slug(&base);
    let title = pretty_name(&base);
    let size_bytes = std::fs::metadata(&abs_path)?.len();
    let sha256 = compute_file_sha256(&abs_path)?;

    if format == ArchiveFormat::AppImage {
        let new_version = extract_appimage_version(&abs_path).or_else(|| parse_semver_str(&base));
        let (exist_dir, exist_desktop) = xdg::find_existing_install(&slug, None, registry);
        let old_version = exist_dir.as_deref().and_then(extract_version_from_dir);
        let relation = if exist_dir.is_some() {
            compare_versions(old_version.as_deref(), new_version.as_deref())
        } else {
            VersionRelation::New
        };
        return Ok(PackageInspection {
            path: abs_path,
            filename: filename.clone(),
            format,
            kind: PackageKind::AppImage,
            title,
            slug: slug.clone(),
            size_bytes,
            sha256,
            entry_count: 1,
            exec_hint: filename,
            installed: exist_dir.is_some(),
            installed_dir: exist_dir.unwrap_or_else(|| xdg::apps_dir().join(&slug)),
            existing_desktop: exist_desktop,
            old_version,
            new_version,
            relation,
            has_build_scripts: false,
            security_warnings: Vec::new(),
        });
    }

    let mut acc = ScanAccumulator::new(slug.clone());
    match format {
        ArchiveFormat::TarGz => {
            let file = BufReader::with_capacity(256 * 1024, File::open(&abs_path)?);
            scan_tar_reader(GzDecoder::new(file), &mut acc)?;
        }
        ArchiveFormat::TarXz => {
            let file = BufReader::with_capacity(256 * 1024, File::open(&abs_path)?);
            scan_tar_reader(XzDecoder::new(file), &mut acc)?;
        }
        ArchiveFormat::TarZst => {
            let file = BufReader::with_capacity(256 * 1024, File::open(&abs_path)?);
            let dec = ZstdDecoder::new(file)?;
            scan_tar_reader(dec, &mut acc)?;
        }
        ArchiveFormat::TarBz2 => {
            let file = BufReader::with_capacity(256 * 1024, File::open(&abs_path)?);
            scan_tar_reader(BzDecoder::new(file), &mut acc)?;
        }
        ArchiveFormat::Tar => {
            let file = BufReader::with_capacity(256 * 1024, File::open(&abs_path)?);
            scan_tar_reader(file, &mut acc)?;
        }
        ArchiveFormat::Zip => {
            scan_zip_file(&abs_path, &mut acc)?;
        }
        ArchiveFormat::AppImage => unreachable!(),
    }

    acc.exec_candidates
        .sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));

    let (kind, exec_hint) = if let Some((_, first)) = acc.exec_candidates.first() {
        (PackageKind::App, first.clone())
    } else if let Some(first_script) = acc.scripts.first() {
        (PackageKind::Source, first_script.clone())
    } else {
        (PackageKind::Archive, String::new())
    };

    let exec_bn = Path::new(&exec_hint).file_name().and_then(|s| s.to_str());
    let (exist_dir, exist_desktop) = if kind == PackageKind::App {
        xdg::find_existing_install(&slug, exec_bn, registry)
    } else {
        (None, None)
    };

    let old_version = exist_dir.as_deref().and_then(extract_version_from_dir);

    let mut new_version = None;
    if kind == PackageKind::App {
        acc.meta_blobs.sort_by_key(|(prio, _, _)| *prio);
        for (_, mname, txt) in &acc.meta_blobs {
            let v = if mname.to_lowercase().ends_with(".json") {
                read_version_from_json_text(txt, mname)
            } else {
                let head: String = txt.chars().take(256).collect();
                parse_semver_str(&head)
            };
            if v.is_some() {
                new_version = v;
                break;
            }
        }
    }
    if new_version.is_none() {
        new_version = parse_semver_str(&base);
    }

    let relation = if exist_dir.is_some() {
        compare_versions(old_version.as_deref(), new_version.as_deref())
    } else {
        VersionRelation::New
    };

    Ok(PackageInspection {
        path: abs_path,
        filename,
        format,
        kind,
        title,
        slug: slug.clone(),
        size_bytes,
        sha256,
        entry_count: acc.entry_count,
        exec_hint,
        installed: exist_dir.is_some(),
        installed_dir: exist_dir.unwrap_or_else(|| xdg::apps_dir().join(&slug)),
        existing_desktop: exist_desktop,
        old_version,
        new_version,
        relation,
        has_build_scripts: !acc.scripts.is_empty(),
        security_warnings: acc.security_warnings,
    })
}
