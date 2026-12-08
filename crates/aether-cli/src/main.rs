use aether_core::{
    BatchOutcomeKind, PackageKind, Registry, VersionRelation, adopt_discovered_app,
    bundle_from_paths, check_github_update, download_from_remote, export_bundle, extract_here,
    human_size, inspect_package, install_or_update, load_bundle, rollback_app, run_batch_install,
    scan_existing_apps, uninstall_app, xdg,
};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "aether-install-cli",
    version,
    about = "Universal portable application installer & rollback manager for Linux"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect a .tar.*, .zip, or .AppImage package without modifying disk
    Inspect {
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Install or atomically update a portable application (creates rollback snapshot)
    Install {
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Install multiple packages or all packages inside directories in batch
    BatchInstall {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Reinstall even if the same version is already installed
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Import and batch-install packages from a .json bundle or .txt list (paths, URLs, github:owner/repo)
    Import {
        manifest: PathBuf,
        /// Reinstall even if the same version is already installed
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Export currently registered apps to a portable JSON bundle manifest
    Export { output: PathBuf },
    /// Download and install directly from GitHub (`owner/repo`) or an HTTPS URL (verifies SHA-256 if published)
    InstallRemote { source: String },
    /// Scan ~/.local/share/applications for existing portable apps and optionally adopt them into SQLite
    Scan {
        /// Adopt all discovered apps into AetherInstall's registry automatically
        #[arg(long)]
        adopt: bool,
        #[arg(long)]
        json: bool,
    },
    /// Safely extract an archive into a sibling directory (with path-traversal protection)
    Extract { path: PathBuf },
    /// List installed applications registered in SQLite
    List {
        #[arg(long)]
        json: bool,
    },
    /// Roll back an application to a previous version snapshot
    Rollback {
        slug: String,
        #[arg(long)]
        snapshot_id: Option<i64>,
    },
    /// Show rollback snapshots for an application
    Snapshots { slug: String },
    /// Show installation/update/rollback history
    History {
        slug: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Uninstall an application cleanly
    Uninstall {
        slug: String,
        #[arg(long)]
        purge_snapshots: bool,
    },
    /// Link a registered app to a GitHub repository (owner/repo) for update checks
    SetRepo { slug: String, repo: String },
    /// Manually set the recorded version of a registered app (useful for AppImages without metadata)
    SetVersion { slug: String, version: String },
    /// Check GitHub Releases for newer versions
    CheckUpdates { slug: Option<String> },
    /// Register AetherInstall as default XDG MIME handler (opt-in)
    RegisterMime {
        /// Also register .tar.* archive MIME types in addition to AppImage
        #[arg(long)]
        include_archives: bool,
    },
}

fn run() -> aether_core::Result<()> {
    let cli = Cli::parse();
    let registry = Registry::open_default()?;

    match cli.command {
        Commands::Inspect { path, json } => {
            let info = inspect_package(&path, Some(&registry))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                println!("Paquete:     {} ({})", info.filename, info.format.label());
                println!("Nombre:      {} [{}]", info.title, info.slug);
                println!("Tipo:        {:?}", info.kind);
                println!(
                    "Tamaño:      {} ({} entradas)",
                    human_size(info.size_bytes),
                    info.entry_count
                );
                println!("SHA-256:     {}", info.sha256);
                if !info.exec_hint.is_empty() {
                    println!("Ejecutable:  {}", info.exec_hint);
                }
                println!("Destino:     {}", info.installed_dir.display());
                println!(
                    "Estado:      {:?} (instalada: {:?} -> paquete: {:?})",
                    info.relation, info.old_version, info.new_version
                );
                if !info.security_warnings.is_empty() {
                    println!("Advertencias de seguridad:");
                    for w in &info.security_warnings {
                        println!("  ! {w}");
                    }
                }
            }
        }
        Commands::Install { path, json } => {
            let info = inspect_package(&path, Some(&registry))?;
            if !info.kind.is_installable() {
                eprintln!(
                    "Aviso: '{}' parece {:?} (no se detectó ejecutable). Usa `extract` para descomprimirlo.",
                    info.filename, info.kind
                );
                return Err(aether_core::AetherError::NoExecutableFound);
            }
            let res = install_or_update(&info, &registry, &mut |pct, msg| {
                if !json {
                    eprintln!("[{:3.0}%] {msg}", pct * 100.0);
                }
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "✓ {} v{} instalado en {}",
                    res.app.title,
                    res.app.version,
                    res.app.install_dir.display()
                );
                if let Some(snap) = res.snapshot_created {
                    println!(
                        "  Snapshot rollback #{} guardado (v{})",
                        snap.id, snap.version
                    );
                }
                println!("  Ejecutable: {}", res.app.exec_path.display());
                println!("  Acceso .desktop: {}", res.app.desktop_path.display());
            }
        }
        Commands::BatchInstall { paths, force, json } => {
            let manifest = bundle_from_paths(&paths)?;
            let summary = run_batch_install(&manifest, None, &registry, force, &mut |p| {
                if !json {
                    eprintln!("[{:3.0}%] {}", p.fraction * 100.0, p.message);
                }
            });
            print_batch_summary(&summary, json)?;
        }
        Commands::Import {
            manifest: manifest_path,
            force,
            json,
        } => {
            let manifest = load_bundle(&manifest_path)?;
            let base_dir = manifest_path.parent();
            let summary = run_batch_install(&manifest, base_dir, &registry, force, &mut |p| {
                if !json {
                    eprintln!("[{:3.0}%] {}", p.fraction * 100.0, p.message);
                }
            });
            print_batch_summary(&summary, json)?;
        }
        Commands::Export { output } => {
            let manifest = export_bundle(&registry, &output)?;
            println!(
                "✓ Exportadas {} aplicaciones a {}",
                manifest.packages.len(),
                output.display()
            );
        }
        Commands::InstallRemote { source } => {
            eprintln!("Descargando desde {source}…");
            let dl = download_from_remote(&source)?;
            if dl.sha256_verified {
                eprintln!("✓ SHA-256 verificado contra SHA256SUMS del release");
            }
            let info = inspect_package(&dl.local_path, Some(&registry))?;
            let res = install_or_update(&info, &registry, &mut |pct, msg| {
                eprintln!("[{:3.0}%] {msg}", pct * 100.0);
            })?;
            if let Some(repo) = dl.github_repo {
                let _ = registry.set_github_repo(&res.app.slug, Some(&repo));
            }
            println!(
                "✓ {} v{} instalado en {}",
                res.app.title,
                res.app.version,
                res.app.install_dir.display()
            );
        }
        Commands::Scan { adopt, json } => {
            let found = scan_existing_apps(&registry)?;
            if adopt {
                let mut adopted = Vec::new();
                for cand in &found {
                    adopted.push(adopt_discovered_app(cand, &registry)?);
                }
                if json {
                    println!("{}", serde_json::to_string_pretty(&adopted)?);
                } else {
                    println!(
                        "✓ Adoptadas {} aplicaciones en AetherInstall:",
                        adopted.len()
                    );
                    for a in adopted {
                        println!(
                            "  - {} v{} ({})",
                            a.title,
                            a.version,
                            a.install_dir.display()
                        );
                    }
                }
            } else if json {
                println!("{}", serde_json::to_string_pretty(&found)?);
            } else if found.is_empty() {
                println!("No se encontraron aplicaciones portables sin registrar.");
            } else {
                println!("Aplicaciones portables detectadas ({}):", found.len());
                for c in found {
                    println!(
                        "  {:<24} v{:<12} {}",
                        c.slug,
                        c.version,
                        c.install_dir.display()
                    );
                }
                println!(
                    "\nUsa `aether-install-cli scan --adopt` para adoptarlas en el registro SQLite."
                );
            }
        }
        Commands::Extract { path } => {
            let info = inspect_package(&path, Some(&registry))?;
            if info.kind == PackageKind::AppImage {
                return Err(aether_core::AetherError::UnsupportedFormat(
                    "Los AppImage se instalan con `install`, no requieren extracción".into(),
                ));
            }
            let out = extract_here(&info, &mut |pct, msg| {
                eprintln!("[{:3.0}%] {msg}", pct * 100.0);
            })?;
            println!("✓ Extraído en {}", out.display());
        }
        Commands::List { json } => {
            let apps = registry.list_apps()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&apps)?);
            } else if apps.is_empty() {
                println!("No hay aplicaciones registradas en AetherInstall.");
            } else {
                for a in apps {
                    let repo = a.github_repo.as_deref().unwrap_or("-");
                    println!(
                        "{:<24} v{:<12} snapshots:{:<2} repo:{:<24} {}",
                        a.slug,
                        a.version,
                        a.rollback_count,
                        repo,
                        a.install_dir.display()
                    );
                }
            }
        }
        Commands::Snapshots { slug } => {
            let snaps = registry.list_snapshots(&slug)?;
            if snaps.is_empty() {
                println!("No hay snapshots de rollback para '{slug}'.");
            } else {
                for s in snaps {
                    println!(
                        "#{}  v{:<12} {}  {}",
                        s.id,
                        s.version,
                        s.created_at,
                        s.snapshot_dir.display()
                    );
                }
            }
        }
        Commands::Rollback { slug, snapshot_id } => {
            let restored = rollback_app(&slug, snapshot_id, &registry)?;
            println!(
                "✓ Rollback completado: {} restaurado a v{}",
                restored.title, restored.version
            );
        }
        Commands::History { slug, limit } => {
            let entries = registry.list_history(slug.as_deref(), limit)?;
            if entries.is_empty() {
                println!("Sin historial todavía.");
            } else {
                for e in entries {
                    println!(
                        "{}  {:<10} {:<20} {:?} -> {:?}",
                        e.timestamp, e.action, e.slug, e.from_version, e.to_version
                    );
                }
            }
        }
        Commands::Uninstall {
            slug,
            purge_snapshots,
        } => {
            uninstall_app(&slug, &registry, purge_snapshots)?;
            println!("✓ '{}' desinstalado correctamente.", slug);
        }
        Commands::SetRepo { slug, repo } => {
            if registry.set_github_repo(&slug, Some(&repo))? {
                println!("✓ '{}' vinculado a github.com/{}", slug, repo);
            } else {
                return Err(aether_core::AetherError::AppNotRegistered(slug));
            }
        }
        Commands::SetVersion { slug, version } => {
            if registry.set_version(&slug, &version)? {
                println!("✓ Versión de '{}' actualizada a v{}", slug, version);
            } else {
                return Err(aether_core::AetherError::AppNotRegistered(slug));
            }
        }
        Commands::CheckUpdates { slug } => {
            let apps = if let Some(s) = slug {
                vec![
                    registry
                        .get_app(&s)?
                        .ok_or_else(|| aether_core::AetherError::AppNotRegistered(s))?,
                ]
            } else {
                registry
                    .list_apps()?
                    .into_iter()
                    .filter(|a| a.github_repo.is_some())
                    .collect()
            };
            if apps.is_empty() {
                println!(
                    "No hay apps con repositorio GitHub vinculado. Usa `set-repo <slug> <owner/repo>`."
                );
                return Ok(());
            }
            for app in apps {
                match check_github_update(&app) {
                    Ok(res) => {
                        let tag = match res.relation {
                            VersionRelation::Update => "ACTUALIZACIÓN DISPONIBLE",
                            VersionRelation::Same => "Al día",
                            VersionRelation::Downgrade => "Versión local más reciente",
                            _ => "Estado desconocido",
                        };
                        println!(
                            "{} ({}): v{} -> v{} [{}]",
                            res.slug, res.github_repo, res.current_version, res.latest_version, tag
                        );
                        if res.relation == VersionRelation::Update {
                            println!("  Release: {}", res.release_url);
                            if let Some(url) = res.asset_url {
                                println!("  Asset:   {url}");
                            }
                        }
                    }
                    Err(e) => eprintln!("Error revisando {}: {e}", app.slug),
                }
            }
        }
        Commands::RegisterMime { include_archives } => {
            let registered =
                xdg::register_mime_handlers("aether-install.desktop", include_archives)?;
            println!(
                "✓ MIME registrados para aether-install.desktop ({}):",
                registered.len()
            );
            for m in registered {
                println!("  - {m}");
            }
        }
    }

    Ok(())
}

fn print_batch_summary(summary: &aether_core::BatchSummary, json: bool) -> aether_core::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(summary)?);
    } else {
        println!(
            "\nResumen del lote ({} paquetes): {} instaladas · {} actualizadas · {} omitidas · {} errores",
            summary.total, summary.installed, summary.updated, summary.skipped, summary.failed
        );
        for item in &summary.items {
            let icon = match item.outcome {
                BatchOutcomeKind::Installed | BatchOutcomeKind::Updated => "✓",
                BatchOutcomeKind::SkippedSame => "•",
                BatchOutcomeKind::Failed => "✗",
            };
            println!("  {icon} {}: {}", item.label, item.message);
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
