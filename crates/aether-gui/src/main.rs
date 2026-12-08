use aether_core::{
    BatchOutcomeKind, BatchProgress, BatchSummary, BundleManifest, DiscoveredApp, DownloadedRemote,
    InstalledApp, PackageInspection, PackageKind, Registry, VersionRelation, adopt_discovered_app,
    bundle_from_paths, check_github_update, download_from_remote, export_bundle, extract_here,
    human_size, inspect_package, install_or_update, load_bundle, rollback_app, run_batch_install,
    scan_existing_apps, uninstall_app,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const APP_ID: &str = "com.aether.AetherInstall";
const EMBEDDED_CSS: &str = include_str!("../../../assets/style.css");

fn load_styles() {
    let Some(display) = gdk::Display::default() else {
        return;
    };

    if let Some(cfg) = dirs::config_dir() {
        for rel in ["gokko-finder/finder.css", "aether-install/style.css"] {
            let p = cfg.join(rel);
            if p.is_file() {
                let user_provider = gtk4::CssProvider::new();
                user_provider.load_from_path(&p);
                gtk4::style_context_add_provider_for_display(
                    &display,
                    &user_provider,
                    gtk4::STYLE_PROVIDER_PRIORITY_USER,
                );
            }
        }
    }

    let base_provider = gtk4::CssProvider::new();
    base_provider.load_from_string(EMBEDDED_CSS);
    gtk4::style_context_add_provider_for_display(
        &display,
        &base_provider,
        gtk4::STYLE_PROVIDER_PRIORITY_USER + 10,
    );
}

fn bind_escape_to_close(win: &adw::ApplicationWindow) {
    let key_ctrl = gtk4::EventControllerKey::new();
    let w = win.clone();
    key_ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            w.close();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    win.add_controller(key_ctrl);
}

fn set_a11y_label(widget: &impl IsA<gtk4::Accessible>, label: &str) {
    widget.update_property(&[gtk4::accessible::Property::Label(label)]);
}

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn badge_label(text: &str, css_class: &str) -> gtk4::Label {
    let lbl = gtk4::Label::new(Some(text));
    lbl.add_css_class("aether-badge");
    lbl.add_css_class(css_class);
    lbl.set_halign(gtk4::Align::Start);
    lbl
}

type RefreshCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

enum WorkerMsg {
    Progress(f64, String),
    DoneInstall(Box<Result<aether_core::InstallResult, String>>),
    DoneExtract(Result<PathBuf, String>),
}

fn open_installer_window(app: &adw::Application, archive_path: PathBuf) {
    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("AetherInstall")
        .default_width(520)
        .default_height(360)
        .resizable(false)
        .build();
    win.add_css_class("aether-window");
    bind_escape_to_close(&win);

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&gtk4::Label::new(Some("AetherInstall"))));
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    body.set_margin_top(20);
    body.set_margin_bottom(22);
    body.set_margin_start(24);
    body.set_margin_end(24);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    let icon = gtk4::Image::from_icon_name("package-x-generic");
    icon.set_pixel_size(58);
    top.append(&icon);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    title_col.set_valign(gtk4::Align::Center);
    title_col.set_hexpand(true);

    let filename = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Paquete".to_string());

    let title_lbl = gtk4::Label::new(Some(&filename));
    title_lbl.set_xalign(0.0);
    title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title_lbl.add_css_class("title-2");

    let subtitle_lbl = gtk4::Label::new(Some("Analizando paquete y comparando versiones…"));
    subtitle_lbl.set_xalign(0.0);
    subtitle_lbl.add_css_class("dim-meta");

    let badge_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    title_col.append(&title_lbl);
    title_col.append(&subtitle_lbl);
    title_col.append(&badge_slot);
    top.append(&title_col);
    body.append(&top);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("aether-card");
    let details_lbl = gtk4::Label::new(Some("Leyendo estructura del archivo en una sola pasada…"));
    details_lbl.set_xalign(0.0);
    details_lbl.set_wrap(true);
    details_lbl.set_selectable(true);
    card.append(&details_lbl);
    body.append(&card);

    let progress = gtk4::ProgressBar::new();
    progress.set_visible(false);
    body.append(&progress);

    let status_lbl = gtk4::Label::new(None);
    status_lbl.set_xalign(0.0);
    status_lbl.add_css_class("dim-meta");
    status_lbl.set_visible(false);
    body.append(&status_lbl);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    body.append(&spacer);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    actions.set_halign(gtk4::Align::End);
    body.append(&actions);

    toolbar_view.set_content(Some(&body));
    win.set_content(Some(&toolbar_view));
    win.present();

    let (tx, rx) = mpsc::channel::<Result<PackageInspection, String>>();
    let path_bg = archive_path.clone();
    thread::spawn(move || {
        let reg = Registry::open_default().ok();
        let res = inspect_package(&path_bg, reg.as_ref()).map_err(|e| e.to_string());
        let _ = tx.send(res);
    });

    let win_c = win.clone();
    let icon_c = icon.clone();
    let title_c = title_lbl.clone();
    let sub_c = subtitle_lbl.clone();
    let badge_c = badge_slot.clone();
    let details_c = details_lbl.clone();
    let progress_c = progress.clone();
    let status_c = status_lbl.clone();
    let actions_c = actions.clone();

    glib::timeout_add_local(Duration::from_millis(40), move || match rx.try_recv() {
        Ok(Ok(info)) => {
            render_inspection(
                &win_c,
                &icon_c,
                &title_c,
                &sub_c,
                &badge_c,
                &details_c,
                &progress_c,
                &status_c,
                &actions_c,
                info,
            );
            glib::ControlFlow::Break
        }
        Ok(Err(err)) => {
            icon_c.set_icon_name(Some("dialog-error"));
            sub_c.set_text("No se pudo abrir el paquete");
            details_c.set_text(&err);
            clear_box(&actions_c);
            let close_btn = gtk4::Button::with_label("Cerrar");
            let w = win_c.clone();
            close_btn.connect_clicked(move |_| w.close());
            actions_c.append(&close_btn);
            glib::ControlFlow::Break
        }
        Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
    });
}

#[allow(clippy::too_many_arguments)]
fn render_inspection(
    win: &adw::ApplicationWindow,
    icon: &gtk4::Image,
    title_lbl: &gtk4::Label,
    subtitle_lbl: &gtk4::Label,
    badge_slot: &gtk4::Box,
    details_lbl: &gtk4::Label,
    progress: &gtk4::ProgressBar,
    status_lbl: &gtk4::Label,
    actions: &gtk4::Box,
    info: PackageInspection,
) {
    title_lbl.set_text(&info.title);
    clear_box(badge_slot);
    clear_box(actions);

    let size_txt = human_size(info.size_bytes);
    let home = dirs::home_dir().unwrap_or_default();
    let pretty_dest = info
        .installed_dir
        .strip_prefix(&home)
        .map(|p| format!("~/{}", p.display()))
        .unwrap_or_else(|_| info.installed_dir.display().to_string());

    let mut lines: Vec<String> = Vec::new();
    let mut primary_label = "Instalar aplicación".to_string();

    if info.kind.is_installable() {
        icon.set_icon_name(Some("system-software-install"));
        let old_v = info.old_version.as_deref();
        let new_v = info.new_version.as_deref();

        match (info.installed, info.relation) {
            (true, VersionRelation::Update) => {
                let ov = old_v.unwrap_or("?");
                let nv = new_v.unwrap_or("?");
                subtitle_lbl.set_text(&format!(
                    "Actualización disponible · v{ov} → v{nv} · {size_txt}"
                ));
                badge_slot.append(&badge_label(
                    &format!("Actualización v{nv}"),
                    "badge-update",
                ));
                primary_label = format!("Actualizar a v{nv}");
            }
            (true, VersionRelation::Same) => {
                let nv = new_v.or(old_v).unwrap_or("?");
                subtitle_lbl.set_text(&format!("Ya tienes instalada la v{nv} · {size_txt}"));
                badge_slot.append(&badge_label("Misma versión", "badge-same"));
                primary_label = format!("Reinstalar v{nv}");
            }
            (true, VersionRelation::Downgrade) => {
                let ov = old_v.unwrap_or("?");
                let nv = new_v.unwrap_or("?");
                subtitle_lbl.set_text(&format!("Versión anterior · v{ov} → v{nv} · {size_txt}"));
                badge_slot.append(&badge_label(&format!("Downgrade v{nv}"), "badge-downgrade"));
                primary_label = format!("Cambiar a v{nv}");
            }
            (true, _) => {
                subtitle_lbl.set_text(&format!("Aplicación ya instalada · {size_txt}"));
                badge_slot.append(&badge_label("Instalada", "badge-same"));
                primary_label = "Actualizar / Reinstalar".to_string();
            }
            (false, _) => {
                if let Some(nv) = new_v {
                    subtitle_lbl.set_text(&format!("Aplicación portátil v{nv} · {size_txt}"));
                    badge_slot.append(&badge_label(&format!("Nueva · v{nv}"), "badge-new"));
                    primary_label = format!("Instalar v{nv}");
                } else {
                    subtitle_lbl.set_text(&format!("Aplicación portátil · {size_txt}"));
                    badge_slot.append(&badge_label("Nueva app", "badge-new"));
                }
            }
        }

        if !info.exec_hint.is_empty() {
            lines.push(format!("Ejecutable detectado: {}", info.exec_hint));
        }
        lines.push(format!("Destino: {pretty_dest}"));
        if info.installed {
            lines.push(
                "Se guardará un snapshot automático para rollback y se conservará tu .desktop actual."
                    .to_string(),
            );
        } else {
            lines.push(
                "Se registrará en SQLite con acceso directo XDG y comando en ~/.local/bin."
                    .to_string(),
            );
        }
    } else if info.kind == PackageKind::Source {
        icon.set_icon_name(Some("folder-development"));
        subtitle_lbl.set_text(&format!("Paquete de código fuente · {size_txt}"));
        badge_slot.append(&badge_label("Código fuente", "badge-downgrade"));
        lines.push(format!("Script/proyecto detectado: {}", info.exec_hint));
        lines.push(
            "No se encontró binario precompilado. Recomendado: extraer en esta carpeta."
                .to_string(),
        );
    } else {
        icon.set_icon_name(Some("package-x-generic"));
        subtitle_lbl.set_text(&format!(
            "Archivo {} · {} archivos · {size_txt}",
            info.format.label(),
            info.entry_count
        ));
        badge_slot.append(&badge_label("Archivo", "badge-same"));
        lines.push(
            "No contiene aplicación ejecutable. Puedes extraerlo de forma segura aquí.".to_string(),
        );
    }

    if !info.sha256.is_empty() {
        let short_sha: String = info.sha256.chars().take(16).collect();
        lines.push(format!("SHA-256: {short_sha}…"));
    }

    if !info.security_warnings.is_empty() {
        badge_slot.append(&badge_label(
            &format!("{} alertas", info.security_warnings.len()),
            "badge-warn",
        ));
        lines.push(format!("⚠ Seguridad: {}", info.security_warnings[0]));
    }

    details_lbl.set_text(&lines.join("\n"));

    let info_rc = Rc::new(info);

    if info_rc.installed {
        let uninstall_btn = gtk4::Button::with_label("Desinstalar");
        uninstall_btn.add_css_class("destructive-action");
        let slug = info_rc.slug.clone();
        let title = info_rc.title.clone();
        let w = win.clone();
        let sub = subtitle_lbl.clone();
        let det = details_lbl.clone();
        let act = actions.clone();
        uninstall_btn.connect_clicked(move |_| {
            match Registry::open_default().and_then(|r| uninstall_app(&slug, &r, false)) {
                Ok(()) => {
                    sub.set_text("Desinstalado correctamente");
                    det.set_text(&format!(
                        "{title} fue eliminado (snapshots conservados en AetherInstall)."
                    ));
                    clear_box(&act);
                    let close_btn = gtk4::Button::with_label("Cerrar");
                    let wc = w.clone();
                    close_btn.connect_clicked(move |_| wc.close());
                    act.append(&close_btn);
                }
                Err(e) => {
                    det.set_text(&format!("Error al desinstalar: {e}"));
                }
            }
        });
        actions.append(&uninstall_btn);
    }

    if info_rc.kind != PackageKind::AppImage {
        let extract_label = if info_rc.kind.is_installable() {
            "Solo extraer"
        } else {
            "Extraer aquí"
        };
        let extract_btn = gtk4::Button::with_label(extract_label);
        if !info_rc.kind.is_installable() {
            extract_btn.add_css_class("suggested-action");
        }
        let info_e = info_rc.clone();
        let win_e = win.clone();
        let prog_e = progress.clone();
        let stat_e = status_lbl.clone();
        let act_e = actions.clone();
        let sub_e = subtitle_lbl.clone();
        let det_e = details_lbl.clone();
        extract_btn.connect_clicked(move |_| {
            start_background_op(
                &win_e,
                &prog_e,
                &stat_e,
                &act_e,
                &sub_e,
                &det_e,
                (*info_e).clone(),
                false,
            );
        });
        actions.append(&extract_btn);
    }

    if info_rc.kind.is_installable() {
        let install_btn = gtk4::Button::with_label(&primary_label);
        install_btn.add_css_class("suggested-action");
        let info_i = info_rc.clone();
        let win_i = win.clone();
        let prog_i = progress.clone();
        let stat_i = status_lbl.clone();
        let act_i = actions.clone();
        let sub_i = subtitle_lbl.clone();
        let det_i = details_lbl.clone();
        install_btn.connect_clicked(move |_| {
            start_background_op(
                &win_i,
                &prog_i,
                &stat_i,
                &act_i,
                &sub_i,
                &det_i,
                (*info_i).clone(),
                true,
            );
        });
        actions.append(&install_btn);
    }
}

#[allow(clippy::too_many_arguments)]
fn start_background_op(
    win: &adw::ApplicationWindow,
    progress: &gtk4::ProgressBar,
    status_lbl: &gtk4::Label,
    actions: &gtk4::Box,
    subtitle_lbl: &gtk4::Label,
    details_lbl: &gtk4::Label,
    info: PackageInspection,
    do_install: bool,
) {
    actions.set_sensitive(false);
    progress.set_visible(true);
    progress.set_fraction(0.1);
    status_lbl.set_visible(true);
    status_lbl.set_text(if do_install {
        "Iniciando instalación…"
    } else {
        "Extrayendo archivos…"
    });

    let (tx, rx) = mpsc::channel::<WorkerMsg>();
    thread::spawn(move || {
        let tx_p = tx.clone();
        if do_install {
            let res = Registry::open_default()
                .and_then(|reg| {
                    install_or_update(&info, &reg, &mut |frac, msg| {
                        let _ = tx_p.send(WorkerMsg::Progress(frac, msg.to_string()));
                    })
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(WorkerMsg::DoneInstall(Box::new(res)));
        } else {
            let res = extract_here(&info, &mut |frac, msg| {
                let _ = tx_p.send(WorkerMsg::Progress(frac, msg.to_string()));
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(WorkerMsg::DoneExtract(res));
        }
    });

    let win_c = win.clone();
    let prog_c = progress.clone();
    let stat_c = status_lbl.clone();
    let act_c = actions.clone();
    let sub_c = subtitle_lbl.clone();
    let det_c = details_lbl.clone();

    glib::timeout_add_local(Duration::from_millis(50), move || {
        loop {
            match rx.try_recv() {
                Ok(WorkerMsg::Progress(frac, msg)) => {
                    prog_c.set_fraction(frac.clamp(0.0, 1.0));
                    stat_c.set_text(&msg);
                }
                Ok(WorkerMsg::DoneInstall(boxed)) => match *boxed {
                    Ok(res) => {
                        prog_c.set_fraction(1.0);
                        stat_c.set_text("Instalación completada");
                        sub_c.set_text(&format!(
                            "{} v{} listo para usar",
                            res.app.title, res.app.version
                        ));
                        let mut summary = format!(
                            "Instalado en: {}\nEjecutable: {}",
                            res.app.install_dir.display(),
                            res.app.exec_path.display()
                        );
                        if let Some(snap) = res.snapshot_created {
                            summary.push_str(&format!(
                                "\nSnapshot de rollback #{} guardado (v{}).",
                                snap.id, snap.version
                            ));
                        }
                        det_c.set_text(&summary);

                        act_c.set_sensitive(true);
                        clear_box(&act_c);

                        let close_btn = gtk4::Button::with_label("Cerrar");
                        let wc = win_c.clone();
                        close_btn.connect_clicked(move |_| wc.close());
                        act_c.append(&close_btn);

                        let launch_btn = gtk4::Button::with_label("Abrir aplicación");
                        launch_btn.add_css_class("suggested-action");
                        let exe = res.app.exec_path.clone();
                        let wc2 = win_c.clone();
                        launch_btn.connect_clicked(move |_| {
                            let _ = Command::new(&exe).spawn();
                            wc2.close();
                        });
                        act_c.append(&launch_btn);
                        return glib::ControlFlow::Break;
                    }
                    Err(err) => {
                        prog_c.set_visible(false);
                        stat_c.set_text("Error durante la instalación");
                        det_c.set_text(&err);
                        act_c.set_sensitive(true);
                        return glib::ControlFlow::Break;
                    }
                },
                Ok(WorkerMsg::DoneExtract(Ok(dest))) => {
                    prog_c.set_fraction(1.0);
                    stat_c.set_text("Extracción completada");
                    sub_c.set_text("Archivos extraídos correctamente");
                    det_c.set_text(&format!("Carpeta: {}", dest.display()));
                    act_c.set_sensitive(true);
                    clear_box(&act_c);

                    let close_btn = gtk4::Button::with_label("Cerrar");
                    let wc = win_c.clone();
                    close_btn.connect_clicked(move |_| wc.close());
                    act_c.append(&close_btn);

                    let open_btn = gtk4::Button::with_label("Abrir carpeta");
                    open_btn.add_css_class("suggested-action");
                    let d = dest.clone();
                    let wc2 = win_c.clone();
                    open_btn.connect_clicked(move |_| {
                        let _ = Command::new("xdg-open").arg(&d).spawn();
                        wc2.close();
                    });
                    act_c.append(&open_btn);
                    return glib::ControlFlow::Break;
                }
                Ok(WorkerMsg::DoneExtract(Err(err))) => {
                    prog_c.set_visible(false);
                    stat_c.set_text("Error al extraer");
                    det_c.set_text(&err);
                    act_c.set_sensitive(true);
                    return glib::ControlFlow::Break;
                }
                Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
            }
        }
    });
}

enum BatchMsg {
    Progress(BatchProgress),
    Done(BatchSummary),
}

fn open_batch_window(
    app: &adw::Application,
    manifest: BundleManifest,
    base_dir: Option<PathBuf>,
    source_label: String,
    on_complete: Option<RefreshCallback>,
) {
    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("AetherInstall: Instalación en lote")
        .default_width(580)
        .default_height(430)
        .build();
    win.add_css_class("aether-window");
    bind_escape_to_close(&win);

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&gtk4::Label::new(Some("Importar lote"))));
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    body.set_margin_top(18);
    body.set_margin_bottom(20);
    body.set_margin_start(22);
    body.set_margin_end(22);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    let icon = gtk4::Image::from_icon_name("com.aether.AetherInstall");
    icon.set_pixel_size(48);
    top.append(&icon);

    let hdr_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    let title_lbl = gtk4::Label::new(Some(&format!(
        "Lote de {} paquete(s)",
        manifest.packages.len()
    )));
    title_lbl.add_css_class("title-2");
    title_lbl.set_xalign(0.0);
    let sub_lbl = gtk4::Label::new(Some(&source_label));
    sub_lbl.add_css_class("dim-meta");
    sub_lbl.set_xalign(0.0);
    hdr_col.append(&title_lbl);
    hdr_col.append(&sub_lbl);
    top.append(&hdr_col);
    body.append(&top);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);
    let items_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    for spec in &manifest.packages {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("aether-app-row");
        let lbl = gtk4::Label::new(Some(&spec.display_label()));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        let src_tag = if spec.github.is_some() {
            "GitHub"
        } else if spec.url.is_some() {
            "URL"
        } else {
            "Local"
        };
        row.append(&lbl);
        row.append(&badge_label(src_tag, "badge-same"));
        items_box.append(&row);
    }
    scroll.set_child(Some(&items_box));
    body.append(&scroll);

    let progress = gtk4::ProgressBar::new();
    progress.set_visible(false);
    body.append(&progress);

    let status_lbl = gtk4::Label::new(None);
    status_lbl.set_xalign(0.0);
    status_lbl.add_css_class("dim-meta");
    status_lbl.set_visible(false);
    body.append(&status_lbl);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    actions.set_halign(gtk4::Align::End);

    let force_check = gtk4::CheckButton::with_label("Reinstalar misma versión");
    force_check.set_hexpand(true);
    actions.append(&force_check);

    let cancel_btn = gtk4::Button::with_label("Cancelar");
    let wc = win.clone();
    cancel_btn.connect_clicked(move |_| wc.close());
    actions.append(&cancel_btn);

    let start_btn = gtk4::Button::with_label("Instalar lote");
    start_btn.add_css_class("suggested-action");
    start_btn.set_sensitive(!manifest.packages.is_empty());
    actions.append(&start_btn);
    body.append(&actions);

    toolbar_view.set_content(Some(&body));
    win.set_content(Some(&toolbar_view));

    let win_s = win.clone();
    let items_s = items_box.clone();
    let prog_s = progress.clone();
    let stat_s = status_lbl.clone();
    let act_s = actions.clone();
    let sub_s = sub_lbl.clone();
    let force_s = force_check.clone();

    start_btn.connect_clicked(move |_| {
        let force = force_s.is_active();
        act_s.set_sensitive(false);
        prog_s.set_visible(true);
        prog_s.set_fraction(0.02);
        stat_s.set_visible(true);
        stat_s.set_text("Iniciando instalación en lote…");

        let (tx, rx) = mpsc::channel::<BatchMsg>();
        let m_bg = manifest.clone();
        let bd_bg = base_dir.clone();
        thread::spawn(move || {
            let tx_p = tx.clone();
            let summary = match Registry::open_default() {
                Ok(reg) => run_batch_install(&m_bg, bd_bg.as_deref(), &reg, force, &mut |p| {
                    let _ = tx_p.send(BatchMsg::Progress(p.clone()));
                }),
                Err(e) => BatchSummary {
                    total: m_bg.packages.len(),
                    installed: 0,
                    updated: 0,
                    skipped: 0,
                    failed: m_bg.packages.len(),
                    items: vec![aether_core::BatchItemResult {
                        label: "Registro SQLite".to_string(),
                        slug: None,
                        version: None,
                        outcome: BatchOutcomeKind::Failed,
                        message: e.to_string(),
                    }],
                },
            };
            let _ = tx.send(BatchMsg::Done(summary));
        });

        let w_c = win_s.clone();
        let ib_c = items_s.clone();
        let pr_c = prog_s.clone();
        let st_c = stat_s.clone();
        let ac_c = act_s.clone();
        let sb_c = sub_s.clone();
        let cb_c = on_complete.clone();

        glib::timeout_add_local(Duration::from_millis(60), move || {
            loop {
                match rx.try_recv() {
                    Ok(BatchMsg::Progress(p)) => {
                        pr_c.set_fraction(p.fraction.clamp(0.0, 1.0));
                        st_c.set_text(&p.message);
                    }
                    Ok(BatchMsg::Done(summary)) => {
                        pr_c.set_fraction(1.0);
                        sb_c.set_text(&format!(
                            "{} instaladas · {} actualizadas · {} omitidas · {} errores",
                            summary.installed, summary.updated, summary.skipped, summary.failed
                        ));
                        st_c.set_text("Lote completado");
                        clear_box(&ib_c);
                        for item in &summary.items {
                            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                            row.add_css_class("aether-app-row");
                            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                            col.set_hexpand(true);
                            let l1 = gtk4::Label::new(Some(&item.label));
                            l1.set_xalign(0.0);
                            l1.add_css_class("heading");
                            let l2 = gtk4::Label::new(Some(&item.message));
                            l2.set_xalign(0.0);
                            l2.add_css_class("dim-meta");
                            l2.set_wrap(true);
                            col.append(&l1);
                            col.append(&l2);
                            row.append(&col);
                            let (btxt, bcls) = match item.outcome {
                                BatchOutcomeKind::Installed => ("Instalada", "badge-new"),
                                BatchOutcomeKind::Updated => ("Actualizada", "badge-update"),
                                BatchOutcomeKind::SkippedSame => ("Omitida", "badge-same"),
                                BatchOutcomeKind::Failed => ("Error", "badge-warn"),
                            };
                            row.append(&badge_label(btxt, bcls));
                            ib_c.append(&row);
                        }
                        ac_c.set_sensitive(true);
                        clear_box(&ac_c);
                        let close_btn = gtk4::Button::with_label("Cerrar");
                        close_btn.add_css_class("suggested-action");
                        let wc = w_c.clone();
                        close_btn.connect_clicked(move |_| wc.close());
                        ac_c.append(&close_btn);
                        if let Some(rf) = cb_c.as_ref()
                            && let Some(f) = rf.borrow().as_ref()
                        {
                            f();
                        }
                        return glib::ControlFlow::Break;
                    }
                    Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
                }
            }
        });
    });

    win.present();
}

fn open_scan_adopt_dialog(
    app: &adw::Application,
    toast_overlay: &adw::ToastOverlay,
    on_complete: RefreshCallback,
) {
    let candidates: Vec<DiscoveredApp> =
        match Registry::open_default().and_then(|r| scan_existing_apps(&r)) {
            Ok(list) => list,
            Err(e) => {
                toast_overlay.add_toast(adw::Toast::new(&format!("Error al escanear: {e}")));
                return;
            }
        };

    if candidates.is_empty() {
        toast_overlay.add_toast(adw::Toast::new(
            "No se encontraron nuevas aplicaciones portables en ~/.local/share",
        ));
        return;
    }

    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("Adoptar apps existentes")
        .default_width(560)
        .default_height(420)
        .build();
    win.add_css_class("aether-window");
    bind_escape_to_close(&win);

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&gtk4::Label::new(Some("Detectar apps existentes"))));
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    body.set_margin_top(16);
    body.set_margin_bottom(18);
    body.set_margin_start(20);
    body.set_margin_end(20);

    let intro = gtk4::Label::new(Some(&format!(
        "Se encontraron {} aplicación(es) portable(s) en tu equipo. Elige cuáles registrar en AetherInstall (no mueve ni modifica sus archivos):",
        candidates.len()
    )));
    intro.set_xalign(0.0);
    intro.set_wrap(true);
    intro.add_css_class("dim-meta");
    body.append(&intro);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    let mut checks: Vec<(gtk4::CheckButton, DiscoveredApp)> = Vec::new();
    for cand in candidates {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("aether-app-row");

        let chk = gtk4::CheckButton::new();
        chk.set_active(true);
        row.append(&chk);

        let icon = if Path::new(&cand.icon_path).is_file() {
            gtk4::Image::from_file(&cand.icon_path)
        } else {
            gtk4::Image::from_icon_name(&cand.icon_path)
        };
        icon.set_pixel_size(32);
        row.append(&icon);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let lbl = gtk4::Label::new(Some(&cand.title));
        lbl.add_css_class("heading");
        lbl.set_xalign(0.0);
        top.append(&lbl);
        if cand.version == "0.0.0" || cand.version.trim().is_empty() {
            top.append(&badge_label("Sin versión", "badge-same"));
        } else {
            top.append(&badge_label(&format!("v{}", cand.version), "badge-new"));
        }
        col.append(&top);

        let plbl = gtk4::Label::new(Some(&cand.install_dir.display().to_string()));
        plbl.set_xalign(0.0);
        plbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        plbl.add_css_class("mono-path");
        col.append(&plbl);
        row.append(&col);

        list_box.append(&row);
        checks.push((chk, cand));
    }

    scroll.set_child(Some(&list_box));
    body.append(&scroll);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label("Cancelar");
    let wc = win.clone();
    cancel_btn.connect_clicked(move |_| wc.close());
    actions.append(&cancel_btn);

    let adopt_btn = gtk4::Button::with_label("Adoptar seleccionadas");
    adopt_btn.add_css_class("suggested-action");
    let win_a = win.clone();
    let toast_a = toast_overlay.clone();
    adopt_btn.connect_clicked(move |_| {
        let mut count = 0usize;
        if let Ok(reg) = Registry::open_default() {
            for (chk, cand) in &checks {
                if chk.is_active() && adopt_discovered_app(cand, &reg).is_ok() {
                    count += 1;
                }
            }
        }
        toast_a.add_toast(adw::Toast::new(&format!(
            "{count} aplicación(es) adoptada(s) en AetherInstall"
        )));
        if let Some(f) = on_complete.borrow().as_ref() {
            f();
        }
        win_a.close();
    });
    actions.append(&adopt_btn);
    body.append(&actions);

    toolbar_view.set_content(Some(&body));
    win.set_content(Some(&toolbar_view));
    win.present();
}

fn open_remote_install_dialog(
    app: &adw::Application,
    toast_overlay: &adw::ToastOverlay,
    prefill: Option<&str>,
    on_complete: Option<RefreshCallback>,
) {
    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("Instalar desde GitHub o URL")
        .default_width(500)
        .default_height(275)
        .resizable(false)
        .build();
    win.add_css_class("aether-window");
    bind_escape_to_close(&win);

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&gtk4::Label::new(Some("Desde GitHub / URL"))));
    toolbar_view.add_top_bar(&header);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    body.set_margin_top(18);
    body.set_margin_bottom(20);
    body.set_margin_start(22);
    body.set_margin_end(22);

    let hint = gtk4::Label::new(Some(
        "Si el release de GitHub incluye SHA256SUMS o .sha256, el paquete se verifica antes de abrir el instalador.",
    ));
    hint.set_xalign(0.0);
    hint.set_wrap(true);
    hint.add_css_class("dim-meta");
    body.append(&hint);

    let field_lbl = gtk4::Label::new(Some("Repositorio GitHub (owner/repo) o URL directa"));
    field_lbl.set_xalign(0.0);
    field_lbl.add_css_class("field-label");
    body.append(&field_lbl);

    let entry = gtk4::Entry::builder()
        .placeholder_text("BurntSushi/ripgrep  o  https://.../paquete.tar.gz")
        .build();
    field_lbl.set_mnemonic_widget(Some(&entry));
    set_a11y_label(&entry, "Repositorio GitHub o URL directa del paquete");
    if let Some(p) = prefill {
        entry.set_text(p);
    }
    body.append(&entry);

    let progress = gtk4::ProgressBar::new();
    progress.set_visible(false);
    body.append(&progress);

    let status_lbl = gtk4::Label::new(None);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    status_lbl.add_css_class("dim-meta");
    status_lbl.set_visible(false);
    body.append(&status_lbl);

    let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    spacer.set_vexpand(true);
    body.append(&spacer);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label("Cancelar");
    let wc = win.clone();
    cancel_btn.connect_clicked(move |_| wc.close());
    actions.append(&cancel_btn);

    let dl_btn = gtk4::Button::with_label("Descargar e instalar");
    dl_btn.add_css_class("suggested-action");
    actions.append(&dl_btn);
    body.append(&actions);

    toolbar_view.set_content(Some(&body));
    win.set_content(Some(&toolbar_view));

    let app_d = app.clone();
    let win_d = win.clone();
    let entry_d = entry.clone();
    let prog_d = progress.clone();
    let stat_d = status_lbl.clone();
    let act_d = actions.clone();
    let toast_d = toast_overlay.clone();

    let dl_btn_enter = dl_btn.clone();
    entry.connect_activate(move |_| {
        dl_btn_enter.emit_clicked();
    });

    dl_btn.connect_clicked(move |_| {
        let src = entry_d.text().trim().to_string();
        if src.is_empty() {
            return;
        }
        act_d.set_sensitive(false);
        entry_d.set_sensitive(false);
        prog_d.set_visible(true);
        prog_d.pulse();
        stat_d.set_visible(true);
        stat_d.set_text("Resolviendo release y descargando paquete…");

        let (tx, rx) = mpsc::channel::<Result<DownloadedRemote, String>>();
        thread::spawn(move || {
            let _ = tx.send(download_from_remote(&src).map_err(|e| e.to_string()));
        });

        let app_c = app_d.clone();
        let win_c = win_d.clone();
        let entry_c = entry_d.clone();
        let prog_c = prog_d.clone();
        let stat_c = stat_d.clone();
        let act_c = act_d.clone();
        let toast_c = toast_d.clone();
        let rf_c = on_complete.clone();

        glib::timeout_add_local(Duration::from_millis(80), move || match rx.try_recv() {
            Ok(Ok(dl)) => {
                if let Some(repo) = dl.github_repo.clone() {
                    // Pre-record repo link after install if app is already registered
                    if let Ok(reg) = Registry::open_default()
                        && let Ok(info) = inspect_package(&dl.local_path, Some(&reg))
                    {
                        let _ = reg.set_github_repo(&info.slug, Some(&repo));
                    }
                }
                if dl.sha256_verified {
                    toast_c.add_toast(adw::Toast::new(
                        "✓ SHA-256 verificado contra GitHub Releases",
                    ));
                }
                if let Some(rf) = rf_c.as_ref()
                    && let Some(f) = rf.borrow().as_ref()
                {
                    f();
                }
                win_c.close();
                open_installer_window(&app_c, dl.local_path);
                glib::ControlFlow::Break
            }
            Ok(Err(err)) => {
                prog_c.set_visible(false);
                stat_c.set_text(&format!("Error: {err}"));
                act_c.set_sensitive(true);
                entry_c.set_sensitive(true);
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => {
                prog_c.pulse();
                glib::ControlFlow::Continue
            }
            Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    });

    win.present();
}

fn open_history_snapshots_dialog(
    gtk_app: &adw::Application,
    installed: &InstalledApp,
    toast_overlay: &adw::ToastOverlay,
    refresh_fn: RefreshCallback,
) {
    let win = adw::ApplicationWindow::builder()
        .application(gtk_app)
        .title(format!("Historial y snapshots: {}", installed.title))
        .default_width(600)
        .default_height(480)
        .build();
    win.add_css_class("aether-window");
    bind_escape_to_close(&win);

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&gtk4::Label::new(Some(&format!(
        "Historial: {}",
        installed.title
    )))));
    toolbar_view.add_top_bar(&header);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    body.set_margin_top(18);
    body.set_margin_bottom(20);
    body.set_margin_start(22);
    body.set_margin_end(22);

    let data_res = Registry::open_default().and_then(|reg| {
        let snaps = reg.list_snapshots(&installed.slug)?;
        let hist = reg.list_history(Some(&installed.slug), 30)?;
        Ok((snaps, hist))
    });

    match data_res {
        Err(err) => {
            let err_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            err_box.add_css_class("aether-error-card");
            let t = gtk4::Label::new(Some("No se pudo leer el historial SQLite"));
            t.add_css_class("heading");
            t.set_xalign(0.0);
            let m = gtk4::Label::new(Some(&err.to_string()));
            m.set_xalign(0.0);
            m.set_wrap(true);
            err_box.append(&t);
            err_box.append(&m);
            body.append(&err_box);
        }
        Ok((snaps, hist)) => {
            let snap_hdr =
                gtk4::Label::new(Some(&format!("Snapshots de rollback ({})", snaps.len())));
            snap_hdr.add_css_class("heading");
            snap_hdr.set_xalign(0.0);
            body.append(&snap_hdr);

            if snaps.is_empty() {
                let empty_snap = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                empty_snap.add_css_class("aether-card");
                let lbl = gtk4::Label::new(Some(
                    "Todavía no hay snapshots guardados. Al actualizar esta app, la versión anterior se guarda aquí automáticamente para restaurarla en un clic.",
                ));
                lbl.set_xalign(0.0);
                lbl.set_wrap(true);
                lbl.add_css_class("dim-meta");
                empty_snap.append(&lbl);
                body.append(&empty_snap);
            } else {
                for snap in snaps {
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
                    row.add_css_class("aether-app-row");

                    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                    col.set_hexpand(true);
                    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    top.append(&badge_label(&format!("v{}", snap.version), "badge-update"));
                    let ts_short: String = snap.created_at.chars().take(19).collect();
                    let ts_lbl = gtk4::Label::new(Some(&ts_short.replace('T', " ")));
                    ts_lbl.add_css_class("dim-meta");
                    top.append(&ts_lbl);
                    col.append(&top);

                    let path_lbl = gtk4::Label::new(Some(&snap.snapshot_dir.display().to_string()));
                    path_lbl.set_xalign(0.0);
                    path_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
                    path_lbl.add_css_class("mono-path");
                    col.append(&path_lbl);
                    row.append(&col);

                    let restore_btn = gtk4::Button::with_label("Restaurar");
                    restore_btn.add_css_class("suggested-action");
                    restore_btn.set_valign(gtk4::Align::Center);
                    let slug = installed.slug.clone();
                    let snap_id = snap.id;
                    let win_r = win.clone();
                    let toast_r = toast_overlay.clone();
                    let rf_r = refresh_fn.clone();
                    restore_btn.connect_clicked(move |_| {
                        match Registry::open_default()
                            .and_then(|r| rollback_app(&slug, Some(snap_id), &r))
                        {
                            Ok(restored) => {
                                toast_r.add_toast(adw::Toast::new(&format!(
                                    "{} restaurado a v{}",
                                    restored.title, restored.version
                                )));
                                if let Some(f) = rf_r.borrow().as_ref() {
                                    f();
                                }
                                win_r.close();
                            }
                            Err(e) => {
                                toast_r.add_toast(adw::Toast::new(&format!(
                                    "Error al restaurar: {e}"
                                )));
                            }
                        }
                    });
                    row.append(&restore_btn);
                    body.append(&row);
                }
            }

            let hist_hdr =
                gtk4::Label::new(Some(&format!("Historial de actividad ({})", hist.len())));
            hist_hdr.add_css_class("heading");
            hist_hdr.set_xalign(0.0);
            hist_hdr.set_margin_top(6);
            body.append(&hist_hdr);

            if hist.is_empty() {
                let empty_hist = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                empty_hist.add_css_class("aether-card");
                let lbl = gtk4::Label::new(Some("Sin eventos registrados para esta aplicación."));
                lbl.set_xalign(0.0);
                lbl.add_css_class("dim-meta");
                empty_hist.append(&lbl);
                body.append(&empty_hist);
            } else {
                for entry in hist {
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                    row.add_css_class("aether-app-row");

                    let (act_txt, act_cls) = match entry.action.as_str() {
                        "install" => ("Instalación", "badge-new"),
                        "update" => ("Actualización", "badge-update"),
                        "rollback" => ("Rollback", "badge-downgrade"),
                        "adopt" => ("Adoptada", "badge-same"),
                        "uninstall" => ("Desinstalada", "badge-warn"),
                        other => (other, "badge-same"),
                    };
                    row.append(&badge_label(act_txt, act_cls));

                    let ver_txt = match (&entry.from_version, &entry.to_version) {
                        (Some(f), Some(t)) => format!("v{f} -> v{t}"),
                        (None, Some(t)) if t != "0.0.0" => format!("v{t}"),
                        (Some(f), None) => format!("v{f}"),
                        _ => "Sin versión".to_string(),
                    };
                    let ver_lbl = gtk4::Label::new(Some(&ver_txt));
                    ver_lbl.set_xalign(0.0);
                    ver_lbl.set_hexpand(true);
                    row.append(&ver_lbl);

                    let ts_short: String = entry.timestamp.chars().take(19).collect();
                    let ts_lbl = gtk4::Label::new(Some(&ts_short.replace('T', " ")));
                    ts_lbl.add_css_class("mono-path");
                    row.append(&ts_lbl);
                    body.append(&row);
                }
            }
        }
    }

    scroll.set_child(Some(&body));
    toolbar_view.set_content(Some(&scroll));
    win.set_content(Some(&toolbar_view));
    win.present();
}

fn open_manager_window(app: &adw::Application) {
    let win = adw::ApplicationWindow::builder()
        .application(app)
        .title("AetherInstall")
        .default_width(720)
        .default_height(500)
        .build();
    win.add_css_class("aether-window");

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&gtk4::Label::new(Some("AetherInstall"))));

    let open_pkg_btn = gtk4::Button::with_label("Instalar…");
    open_pkg_btn.add_css_class("suggested-action");
    open_pkg_btn.set_tooltip_text(Some(
        "Selecciona uno o varios paquetes (.tar.*, .zip, .AppImage)",
    ));
    header.pack_start(&open_pkg_btn);

    let import_btn = gtk4::MenuButton::builder()
        .label("Importar lote")
        .tooltip_text("Instalar varios paquetes, una carpeta entera o un manifiesto .json/.txt")
        .build();

    let import_popover = gtk4::Popover::new();
    let pop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    pop_box.set_margin_top(6);
    pop_box.set_margin_bottom(6);
    pop_box.set_margin_start(6);
    pop_box.set_margin_end(6);

    let batch_files_btn = gtk4::Button::with_label("Varios paquetes (.tar.*, .zip, .AppImage)…");
    batch_files_btn.add_css_class("flat");
    batch_files_btn.set_halign(gtk4::Align::Fill);

    let batch_folder_btn = gtk4::Button::with_label("Carpeta con paquetes…");
    batch_folder_btn.add_css_class("flat");
    batch_folder_btn.set_halign(gtk4::Align::Fill);

    let batch_manifest_btn = gtk4::Button::with_label("Manifiesto (.json / .txt)…");
    batch_manifest_btn.add_css_class("flat");
    batch_manifest_btn.set_halign(gtk4::Align::Fill);

    let batch_remote_btn = gtk4::Button::with_label("Desde GitHub / URL…");
    batch_remote_btn.add_css_class("flat");
    batch_remote_btn.set_halign(gtk4::Align::Fill);

    pop_box.append(&batch_files_btn);
    pop_box.append(&batch_folder_btn);
    pop_box.append(&batch_manifest_btn);
    pop_box.append(&batch_remote_btn);
    import_popover.set_child(Some(&pop_box));
    import_btn.set_popover(Some(&import_popover));
    header.pack_start(&import_btn);

    let refresh_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some("Recargar lista"));
    set_a11y_label(&refresh_btn, "Recargar lista de aplicaciones");
    header.pack_end(&refresh_btn);

    let export_btn = gtk4::Button::from_icon_name("document-save-symbolic");
    export_btn.set_tooltip_text(Some("Exportar lista de apps a bundle JSON"));
    set_a11y_label(&export_btn, "Exportar aplicaciones a archivo JSON");
    header.pack_end(&export_btn);

    let scan_btn = gtk4::Button::from_icon_name("system-search-symbolic");
    scan_btn.set_tooltip_text(Some("Detectar y adoptar apps portables existentes"));
    set_a11y_label(&scan_btn, "Detectar y adoptar aplicaciones existentes");
    header.pack_end(&scan_btn);

    toolbar_view.add_top_bar(&header);

    let scroll = gtk4::ScrolledWindow::new();
    scroll.set_vexpand(true);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    list_box.set_margin_top(18);
    list_box.set_margin_bottom(18);
    list_box.set_margin_start(20);
    list_box.set_margin_end(20);
    scroll.set_child(Some(&list_box));

    let toast_overlay = adw::ToastOverlay::new();
    toast_overlay.set_child(Some(&scroll));
    toolbar_view.set_content(Some(&toast_overlay));
    win.set_content(Some(&toolbar_view));

    let refresh_fn: RefreshCallback = Rc::new(RefCell::new(None));
    let refresh_fn_inner = refresh_fn.clone();
    let app_mgr = app.clone();
    let list_c = list_box.clone();
    let toast_c = toast_overlay.clone();

    *refresh_fn.borrow_mut() = Some(Box::new(move || {
        populate_manager_list(&app_mgr, &list_c, &toast_c, &refresh_fn_inner);
    }));

    // Drag & Drop support directly onto the Manager window (1 file, multiple files, folder, or manifest)
    {
        let drop_target =
            gtk4::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let scroll_enter = scroll.clone();
        drop_target.connect_enter(move |_, _, _| {
            scroll_enter.add_css_class("drop-hover");
            gdk::DragAction::COPY
        });
        let scroll_leave = scroll.clone();
        drop_target.connect_leave(move |_| {
            scroll_leave.remove_css_class("drop-hover");
        });
        let scroll_drop = scroll.clone();
        let app_drop = app.clone();
        let toast_drop = toast_overlay.clone();
        let rf_drop = refresh_fn.clone();
        drop_target.connect_drop(move |_, value, _, _| {
            scroll_drop.remove_css_class("drop-hover");
            let Ok(file_list) = value.get::<gdk::FileList>() else {
                return false;
            };
            let paths: Vec<PathBuf> = file_list
                .files()
                .into_iter()
                .filter_map(|f| f.path())
                .collect();
            if paths.is_empty() {
                return false;
            }
            if paths.len() == 1 {
                let p = &paths[0];
                if p.is_dir() {
                    match bundle_from_paths(std::slice::from_ref(p)) {
                        Ok(m) if !m.packages.is_empty() => {
                            let label = p
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| p.display().to_string());
                            open_batch_window(
                                &app_drop,
                                m,
                                Some(p.clone()),
                                format!("Carpeta: {label}"),
                                Some(rf_drop.clone()),
                            );
                        }
                        _ => {
                            toast_drop.add_toast(adw::Toast::new(
                                "No se encontraron paquetes en esa carpeta",
                            ));
                        }
                    }
                    return true;
                }
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_lowercase)
                    .unwrap_or_default();
                if ext == "json" || ext == "txt" {
                    match load_bundle(p) {
                        Ok(m) => {
                            let base_dir = p.parent().map(Path::to_path_buf);
                            let label = p
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| p.display().to_string());
                            open_batch_window(&app_drop, m, base_dir, label, Some(rf_drop.clone()));
                        }
                        Err(e) => {
                            toast_drop.add_toast(adw::Toast::new(&format!(
                                "Error al leer manifiesto: {e}"
                            )));
                        }
                    }
                    return true;
                }
                open_installer_window(&app_drop, p.clone());
                return true;
            }

            if let Ok(m) = bundle_from_paths(&paths) {
                open_batch_window(
                    &app_drop,
                    m,
                    None,
                    format!("{} paquetes arrastrados", paths.len()),
                    Some(rf_drop.clone()),
                );
                return true;
            }
            false
        });
        scroll.add_controller(drop_target);
    }

    if let Some(f) = refresh_fn.borrow().as_ref() {
        f();
    }

    let rf = refresh_fn.clone();
    refresh_btn.connect_clicked(move |_| {
        if let Some(f) = rf.borrow().as_ref() {
            f();
        }
    });

    let app_c = app.clone();
    let win_c = win.clone();
    let rf_open = refresh_fn.clone();
    open_pkg_btn.connect_clicked(move |_| {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some("Paquetes Linux (.tar.*, .zip, .AppImage)"));
        for pat in [
            "*.tar.gz",
            "*.tgz",
            "*.tar.xz",
            "*.txz",
            "*.tar.zst",
            "*.tzst",
            "*.tar.bz2",
            "*.tbz2",
            "*.tar",
            "*.zip",
            "*.AppImage",
            "*.appimage",
        ] {
            filter.add_pattern(pat);
        }
        let filters = gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);

        let dialog = gtk4::FileDialog::builder()
            .title("Seleccionar uno o varios paquetes portables")
            .filters(&filters)
            .build();
        let app_d = app_c.clone();
        let rf_d = rf_open.clone();
        dialog.open_multiple(Some(&win_c), gio::Cancellable::NONE, move |res| {
            if let Ok(list) = res {
                let mut paths = Vec::new();
                for i in 0..list.n_items() {
                    if let Some(obj) = list.item(i)
                        && let Ok(file) = obj.downcast::<gio::File>()
                        && let Some(p) = file.path()
                    {
                        paths.push(p);
                    }
                }
                if paths.len() == 1 {
                    open_installer_window(&app_d, paths.remove(0));
                } else if paths.len() > 1
                    && let Ok(manifest) = bundle_from_paths(&paths)
                {
                    open_batch_window(
                        &app_d,
                        manifest,
                        None,
                        format!("{} archivos seleccionados", paths.len()),
                        Some(rf_d.clone()),
                    );
                }
            }
        });
    });

    {
        let app_bf = app.clone();
        let win_bf = win.clone();
        let rf_bf = refresh_fn.clone();
        let pop_bf = import_popover.clone();
        batch_files_btn.connect_clicked(move |_| {
            pop_bf.popdown();
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Paquetes Linux (.tar.*, .zip, .AppImage)"));
            for pat in [
                "*.tar.gz",
                "*.tgz",
                "*.tar.xz",
                "*.txz",
                "*.tar.zst",
                "*.tzst",
                "*.tar.bz2",
                "*.tbz2",
                "*.tar",
                "*.zip",
                "*.AppImage",
                "*.appimage",
            ] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title("Seleccionar varios paquetes para instalar en lote")
                .filters(&filters)
                .build();
            let app_d = app_bf.clone();
            let rf_d = rf_bf.clone();
            dialog.open_multiple(Some(&win_bf), gio::Cancellable::NONE, move |res| {
                if let Ok(list) = res {
                    let mut paths = Vec::new();
                    for i in 0..list.n_items() {
                        if let Some(obj) = list.item(i)
                            && let Ok(file) = obj.downcast::<gio::File>()
                            && let Some(p) = file.path()
                        {
                            paths.push(p);
                        }
                    }
                    if !paths.is_empty()
                        && let Ok(manifest) = bundle_from_paths(&paths)
                    {
                        open_batch_window(
                            &app_d,
                            manifest,
                            None,
                            format!("{} archivos seleccionados", paths.len()),
                            Some(rf_d.clone()),
                        );
                    }
                }
            });
        });
    }

    {
        let app_fd = app.clone();
        let win_fd = win.clone();
        let toast_fd = toast_overlay.clone();
        let rf_fd = refresh_fn.clone();
        let pop_fd = import_popover.clone();
        batch_folder_btn.connect_clicked(move |_| {
            pop_fd.popdown();
            let dialog = gtk4::FileDialog::builder()
                .title("Seleccionar carpeta con paquetes (.tar.*, .zip, .AppImage)")
                .build();
            let app_d = app_fd.clone();
            let toast_d = toast_fd.clone();
            let rf_d = rf_fd.clone();
            dialog.select_folder(Some(&win_fd), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(folder) = file.path()
                {
                    match bundle_from_paths(std::slice::from_ref(&folder)) {
                        Ok(manifest) if !manifest.packages.is_empty() => {
                            let label = folder
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| folder.display().to_string());
                            open_batch_window(
                                &app_d,
                                manifest,
                                Some(folder),
                                format!("Carpeta: {label}"),
                                Some(rf_d.clone()),
                            );
                        }
                        Ok(_) => {
                            toast_d.add_toast(adw::Toast::new(
                                "No se encontraron paquetes (.tar.*, .zip, .AppImage) en esa carpeta",
                            ));
                        }
                        Err(e) => {
                            toast_d.add_toast(adw::Toast::new(&format!(
                                "No se pudo leer la carpeta: {e}"
                            )));
                        }
                    }
                }
            });
        });
    }

    {
        let app_imp = app.clone();
        let win_imp = win.clone();
        let toast_imp = toast_overlay.clone();
        let rf_imp = refresh_fn.clone();
        let pop_imp = import_popover.clone();
        batch_manifest_btn.connect_clicked(move |_| {
            pop_imp.popdown();
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Manifiesto AetherInstall (.json, .txt)"));
            filter.add_pattern("*.json");
            filter.add_pattern("*.txt");
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title("Importar manifiesto de paquetes en lote")
                .filters(&filters)
                .build();
            let app_d = app_imp.clone();
            let toast_d = toast_imp.clone();
            let rf_d = rf_imp.clone();
            dialog.open(Some(&win_imp), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    match load_bundle(&path) {
                        Ok(manifest) => {
                            let base_dir = path.parent().map(Path::to_path_buf);
                            let label = path
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            open_batch_window(
                                &app_d,
                                manifest,
                                base_dir,
                                label,
                                Some(rf_d.clone()),
                            );
                        }
                        Err(e) => {
                            toast_d.add_toast(adw::Toast::new(&format!(
                                "No se pudo leer el manifiesto: {e}"
                            )));
                        }
                    }
                }
            });
        });
    }

    {
        let app_rem = app.clone();
        let toast_rem = toast_overlay.clone();
        let rf_rem = refresh_fn.clone();
        let pop_rem = import_popover.clone();
        batch_remote_btn.connect_clicked(move |_| {
            pop_rem.popdown();
            open_remote_install_dialog(&app_rem, &toast_rem, None, Some(rf_rem.clone()));
        });
    }

    {
        let app_sc = app.clone();
        let toast_sc = toast_overlay.clone();
        let rf_sc = refresh_fn.clone();
        scan_btn.connect_clicked(move |_| {
            open_scan_adopt_dialog(&app_sc, &toast_sc, rf_sc.clone());
        });
    }

    let win_exp = win.clone();
    let toast_exp = toast_overlay.clone();
    export_btn.connect_clicked(move |_| {
        let dialog = gtk4::FileDialog::builder()
            .title("Exportar lista de apps instaladas")
            .initial_name("aether-bundle.json")
            .build();
        let toast_d = toast_exp.clone();
        dialog.save(Some(&win_exp), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                match Registry::open_default().and_then(|r| export_bundle(&r, &path)) {
                    Ok(m) => {
                        toast_d.add_toast(adw::Toast::new(&format!(
                            "Exportadas {} apps a {}",
                            m.packages.len(),
                            path.display()
                        )));
                    }
                    Err(e) => {
                        toast_d.add_toast(adw::Toast::new(&format!("Error al exportar: {e}")));
                    }
                }
            }
        });
    });

    win.present();
}

fn populate_manager_list(
    gtk_app: &adw::Application,
    list_box: &gtk4::Box,
    toast_overlay: &adw::ToastOverlay,
    refresh_fn: &RefreshCallback,
) {
    clear_box(list_box);

    let apps_res = Registry::open_default().and_then(|r| r.list_apps());
    let apps: Vec<InstalledApp> = match apps_res {
        Ok(list) => list,
        Err(err) => {
            let err_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
            err_box.add_css_class("aether-error-card");
            let err_title = gtk4::Label::new(Some("No se pudo abrir el registro SQLite"));
            err_title.add_css_class("heading");
            err_title.set_xalign(0.0);
            let err_msg = gtk4::Label::new(Some(&err.to_string()));
            err_msg.set_xalign(0.0);
            err_msg.set_wrap(true);
            let retry_btn = gtk4::Button::with_label("Reintentar");
            retry_btn.set_halign(gtk4::Align::Start);
            let rf_err = refresh_fn.clone();
            retry_btn.connect_clicked(move |_| {
                if let Some(f) = rf_err.borrow().as_ref() {
                    f();
                }
            });
            err_box.append(&err_title);
            err_box.append(&err_msg);
            err_box.append(&retry_btn);
            list_box.append(&err_box);
            return;
        }
    };

    if apps.is_empty() {
        let scan_cta = gtk4::Button::with_label("Detectar apps instaladas");
        scan_cta.add_css_class("suggested-action");
        scan_cta.set_halign(gtk4::Align::Center);
        let app_s = gtk_app.clone();
        let toast_s = toast_overlay.clone();
        let rf_s = refresh_fn.clone();
        scan_cta.connect_clicked(move |_| {
            open_scan_adopt_dialog(&app_s, &toast_s, rf_s.clone());
        });

        let status = adw::StatusPage::builder()
            .icon_name("com.aether.AetherInstall")
            .title("Sin aplicaciones registradas")
            .description(
                "Arrastra aquí paquetes .tar.gz, .zip o .AppImage, usa «Importar lote»\n\
                 o detecta las apps portables que ya tienes instaladas.",
            )
            .child(&scan_cta)
            .build();
        status.set_vexpand(true);
        list_box.append(&status);
        return;
    }

    for app in apps {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
        row.add_css_class("aether-app-row");

        let icon = if Path::new(&app.icon_path).is_file() {
            gtk4::Image::from_file(&app.icon_path)
        } else {
            gtk4::Image::from_icon_name(&app.icon_path)
        };
        icon.set_pixel_size(40);
        row.append(&icon);

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        info_col.set_hexpand(true);

        let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let name_lbl = gtk4::Label::new(Some(&app.title));
        name_lbl.add_css_class("heading");
        name_lbl.set_xalign(0.0);
        top_line.append(&name_lbl);
        if app.version == "0.0.0" || app.version.trim().is_empty() {
            top_line.append(&badge_label("Sin versión", "badge-same"));
        } else {
            top_line.append(&badge_label(&format!("v{}", app.version), "badge-new"));
        }
        if app.rollback_count > 0 {
            top_line.append(&badge_label(
                &format!("{} rollback", app.rollback_count),
                "badge-update",
            ));
        }
        info_col.append(&top_line);

        let path_lbl = gtk4::Label::new(Some(&app.install_dir.display().to_string()));
        path_lbl.set_xalign(0.0);
        path_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        path_lbl.add_css_class("mono-path");
        info_col.append(&path_lbl);
        row.append(&info_col);

        let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        btns.set_valign(gtk4::Align::Center);

        let launch_btn = gtk4::Button::with_label("Abrir");
        let exe = app.exec_path.clone();
        launch_btn.connect_clicked(move |_| {
            let _ = Command::new(&exe).spawn();
        });
        btns.append(&launch_btn);

        if app.rollback_count > 0 {
            let rb_btn = gtk4::Button::with_label("Rollback");
            let slug = app.slug.clone();
            let toast_rb = toast_overlay.clone();
            let rf_rb = refresh_fn.clone();
            rb_btn.connect_clicked(move |_| {
                match Registry::open_default().and_then(|r| rollback_app(&slug, None, &r)) {
                    Ok(restored) => {
                        toast_rb.add_toast(adw::Toast::new(&format!(
                            "{} restaurado a v{}",
                            restored.title, restored.version
                        )));
                        if let Some(f) = rf_rb.borrow().as_ref() {
                            f();
                        }
                    }
                    Err(e) => {
                        toast_rb.add_toast(adw::Toast::new(&format!("Error rollback: {e}")));
                    }
                }
            });
            btns.append(&rb_btn);
        }

        {
            let hist_btn = gtk4::Button::from_icon_name("document-open-recent-symbolic");
            hist_btn.set_tooltip_text(Some("Historial y snapshots de rollback"));
            set_a11y_label(
                &hist_btn,
                &format!("Historial y snapshots de {}", app.title),
            );
            let ga_h = gtk_app.clone();
            let app_h = app.clone();
            let toast_h = toast_overlay.clone();
            let rf_h = refresh_fn.clone();
            hist_btn.connect_clicked(move |_| {
                open_history_snapshots_dialog(&ga_h, &app_h, &toast_h, rf_h.clone());
            });
            btns.append(&hist_btn);
        }

        {
            let link_tip = app
                .github_repo
                .as_deref()
                .map(|r| format!("Metadatos y GitHub: {r}"))
                .unwrap_or_else(|| "Editar versión y repositorio GitHub".to_string());
            let link_btn = gtk4::MenuButton::builder()
                .icon_name("insert-link-symbolic")
                .tooltip_text(&link_tip)
                .build();
            set_a11y_label(&link_btn, &link_tip);
            let link_pop = gtk4::Popover::new();
            let lp_outer = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            lp_outer.set_margin_top(10);
            lp_outer.set_margin_bottom(10);
            lp_outer.set_margin_start(10);
            lp_outer.set_margin_end(10);

            let ver_lbl = gtk4::Label::new(Some("Versión instalada"));
            ver_lbl.set_xalign(0.0);
            ver_lbl.add_css_class("field-label");
            let ver_entry = gtk4::Entry::builder()
                .placeholder_text("ej. 1.0.0")
                .width_chars(24)
                .build();
            ver_lbl.set_mnemonic_widget(Some(&ver_entry));
            set_a11y_label(&ver_entry, "Versión instalada");
            if app.version != "0.0.0" {
                ver_entry.set_text(&app.version);
            }

            let lp_lbl = gtk4::Label::new(Some("Repositorio GitHub (owner/repo)"));
            lp_lbl.set_xalign(0.0);
            lp_lbl.add_css_class("field-label");
            let repo_entry = gtk4::Entry::builder()
                .placeholder_text("owner/repo")
                .width_chars(24)
                .build();
            lp_lbl.set_mnemonic_widget(Some(&repo_entry));
            set_a11y_label(&repo_entry, "Repositorio GitHub en formato owner/repo");
            if let Some(r) = &app.github_repo {
                repo_entry.set_text(r);
            }

            let save_repo_btn = gtk4::Button::with_label("Guardar");
            save_repo_btn.add_css_class("suggested-action");
            save_repo_btn.set_halign(gtk4::Align::End);
            let save_enter1 = save_repo_btn.clone();
            repo_entry.connect_activate(move |_| save_enter1.emit_clicked());
            let save_enter2 = save_repo_btn.clone();
            ver_entry.connect_activate(move |_| save_enter2.emit_clicked());
            let slug_r = app.slug.clone();
            let toast_r = toast_overlay.clone();
            let rf_r = refresh_fn.clone();
            let pop_r = link_pop.clone();
            let entry_r = repo_entry.clone();
            let entry_v = ver_entry.clone();
            save_repo_btn.connect_clicked(move |_| {
                let repo_val = entry_r.text().trim().to_string();
                let ver_val = entry_v.text().trim().to_string();
                let opt = if repo_val.is_empty() {
                    None
                } else {
                    Some(repo_val.as_str())
                };
                if let Ok(reg) = Registry::open_default() {
                    let _ = reg.set_github_repo(&slug_r, opt);
                    if !ver_val.is_empty() {
                        let _ = reg.set_version(&slug_r, ver_val.trim_start_matches('v'));
                    }
                }
                pop_r.popdown();
                toast_r.add_toast(adw::Toast::new("Metadatos actualizados"));
                if let Some(f) = rf_r.borrow().as_ref() {
                    f();
                }
            });
            lp_outer.append(&ver_lbl);
            lp_outer.append(&ver_entry);
            lp_outer.append(&lp_lbl);
            lp_outer.append(&repo_entry);
            lp_outer.append(&save_repo_btn);
            link_pop.set_child(Some(&lp_outer));
            link_btn.set_popover(Some(&link_pop));
            btns.append(&link_btn);
        }

        if app.github_repo.is_some() {
            let upd_btn = gtk4::Button::from_icon_name("software-update-available-symbolic");
            upd_btn.set_tooltip_text(Some("Buscar actualización en GitHub"));
            set_a11y_label(&upd_btn, "Buscar actualización en GitHub");
            let app_clone = app.clone();
            let toast_u = toast_overlay.clone();
            let gtk_app_u = gtk_app.clone();
            let btns_u = btns.clone();
            let rf_u = refresh_fn.clone();
            upd_btn.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                let (tx, rx) = mpsc::channel();
                let a = app_clone.clone();
                thread::spawn(move || {
                    let _ = tx.send(check_github_update(&a).map_err(|e| e.to_string()));
                });
                let tc = toast_u.clone();
                let ga = gtk_app_u.clone();
                let bc = btns_u.clone();
                let rf_c = rf_u.clone();
                let btn_c = btn.clone();
                glib::timeout_add_local(Duration::from_millis(60), move || match rx.try_recv() {
                    Ok(Ok(res)) => {
                        btn_c.set_sensitive(true);
                        match res.relation {
                            VersionRelation::Update => {
                                tc.add_toast(adw::Toast::new(&format!(
                                    "Nueva versión disponible para {}: v{}",
                                    res.slug, res.latest_version
                                )));
                                let now_btn = gtk4::Button::with_label(&format!(
                                    "Actualizar v{}",
                                    res.latest_version
                                ));
                                now_btn.add_css_class("suggested-action");
                                let repo_str = res.github_repo.clone();
                                let ga2 = ga.clone();
                                let tc2 = tc.clone();
                                let rf2 = rf_c.clone();
                                now_btn.connect_clicked(move |_| {
                                    open_remote_install_dialog(
                                        &ga2,
                                        &tc2,
                                        Some(&repo_str),
                                        Some(rf2.clone()),
                                    );
                                });
                                bc.prepend(&now_btn);
                            }
                            VersionRelation::Same => {
                                tc.add_toast(adw::Toast::new(&format!(
                                    "{} ya está en la última versión (v{})",
                                    res.slug, res.latest_version
                                )));
                            }
                            _ => {
                                tc.add_toast(adw::Toast::new(&format!(
                                    "{}: v{} en GitHub",
                                    res.slug, res.latest_version
                                )));
                            }
                        }
                        glib::ControlFlow::Break
                    }
                    Ok(Err(e)) => {
                        btn_c.set_sensitive(true);
                        tc.add_toast(adw::Toast::new(&format!("GitHub: {e}")));
                        glib::ControlFlow::Break
                    }
                    Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
                });
            });
            btns.append(&upd_btn);
        }

        let rm_btn = gtk4::Button::from_icon_name("user-trash-symbolic");
        rm_btn.set_tooltip_text(Some("Desinstalar"));
        set_a11y_label(&rm_btn, &format!("Desinstalar {}", app.title));
        rm_btn.add_css_class("destructive-action");
        let slug_rm = app.slug.clone();
        let title_rm = app.title.clone();
        let toast_rm = toast_overlay.clone();
        let rf_rm = refresh_fn.clone();
        rm_btn.connect_clicked(move |_| {
            match Registry::open_default().and_then(|r| uninstall_app(&slug_rm, &r, false)) {
                Ok(()) => {
                    toast_rm.add_toast(adw::Toast::new(&format!("{title_rm} desinstalado")));
                    if let Some(f) = rf_rm.borrow().as_ref() {
                        f();
                    }
                }
                Err(e) => {
                    toast_rm.add_toast(adw::Toast::new(&format!("Error: {e}")));
                }
            }
        });
        btns.append(&rm_btn);

        row.append(&btns);
        list_box.append(&row);
    }
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();

    app.connect_startup(|_| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        load_styles();
    });

    app.connect_activate(|app| {
        open_manager_window(app);
    });

    app.connect_open(|app, files, _| {
        let paths: Vec<PathBuf> = files.iter().filter_map(|f| f.path()).collect();
        if paths.len() == 1 {
            let p = &paths[0];
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("json"))
                .unwrap_or(false)
                && let Ok(manifest) = load_bundle(p)
            {
                let base_dir = p.parent().map(Path::to_path_buf);
                let label = p
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                open_batch_window(app, manifest, base_dir, label, None);
                return;
            }
            open_installer_window(app, p.clone());
        } else if paths.len() > 1
            && let Ok(manifest) = bundle_from_paths(&paths)
        {
            open_batch_window(
                app,
                manifest,
                None,
                format!("{} paquetes seleccionados", paths.len()),
                None,
            );
        }
    });

    app.run()
}
