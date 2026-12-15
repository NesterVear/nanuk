mod items;
mod ops;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use items::FileItem;

struct State {
    current: PathBuf,
    history: Vec<PathBuf>,
    hist_pos: usize,
    show_hidden: bool,
    query: String,
    grid_mode: bool,
    clipboard: Vec<PathBuf>,
    clipboard_cut: bool,
    store_all: Vec<CachedEntry>,
}

#[derive(Clone)]
struct CachedEntry {
    item: FileItem,
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--priv-op") {
        return run_priv_op(&args[i + 1..]);
    }
    let app = adw::Application::builder()
        .application_id("org.nanuk.Files")
        .build();
    app.connect_activate(build_ui);
    app.run()
}

fn run_priv_op(args: &[String]) -> glib::ExitCode {
    let op = args.first().map(|s| s.as_str()).unwrap_or("");
    let rest: Vec<String> = args
        .iter()
        .skip_while(|a| a.as_str() != "--")
        .skip(1)
        .cloned()
        .collect();
    let paths: Vec<PathBuf> = rest.iter().map(PathBuf::from).collect();
    let res: Result<(), String> = match op {
        "delete" => {
            let f = ops::delete_permanent(&paths);
            if f.is_empty() {
                Ok(())
            } else {
                Err(f[0].1.clone())
            }
        }
        "mkdir" => std::fs::create_dir_all(&paths[0]).map_err(|e| e.to_string()),
        "touch" => std::fs::write(&paths[0], b"").map_err(|e| e.to_string()),
        "rename" => {
            if paths.len() == 2 {
                std::fs::rename(&paths[0], &paths[1]).map_err(|e| e.to_string())
            } else {
                Err("args inválidos".into())
            }
        }
        "move" => {
            if paths.len() >= 2 {
                let dest = paths.last().unwrap().clone();
                let mut err: Option<String> = None;
                for src in &paths[..paths.len() - 1] {
                    let target = dest.join(src.file_name().unwrap_or_default());
                    if let Err(e) = std::fs::rename(src, &target) {
                        err = Some(e.to_string());
                        break;
                    }
                }
                err.map(Err).unwrap_or(Ok(()))
            } else {
                Err("args inválidos".into())
            }
        }
        "copy" => {
            if paths.len() >= 2 {
                let dest = paths.last().unwrap().clone();
                let mut err: Option<String> = None;
                for src in &paths[..paths.len() - 1] {
                    let target = dest.join(src.file_name().unwrap_or_default());
                    if let Err(e) = copy_recursive(src, &target) {
                        err = Some(e.to_string());
                        break;
                    }
                }
                err.map(Err).unwrap_or(Ok(()))
            } else {
                Err("args inválidos".into())
            }
        }
        _ => Err(format!("operación desconocida: {op}")),
    };
    match res {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nanuk-files --priv-op: {e}");
            glib::ExitCode::FAILURE
        }
    }
}

fn copy_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(src)?;
    if m.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_recursive(&e.path(), &dst.join(e.file_name()))?;
        }
    } else {
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

#[derive(Clone)]
struct Ui {
    store: gio::ListStore,
    status: gtk::Label,
    path_entry: gtk::Entry,
    back: gtk::Button,
    fwd: gtk::Button,
}

fn build_ui(app: &adw::Application) {
    // Nanuk fuerza el tema desde gsettings + gtk.css (negro #000, hielo #9fd8ff).
    // No fijamos color-scheme aquí: se hereda del sistema.

    let home = home_dir();
    let state = Rc::new(RefCell::new(State {
        current: home.clone(),
        history: vec![home],
        hist_pos: 0,
        show_hidden: false,
        query: String::new(),
        grid_mode: true,
        clipboard: Vec::new(),
        clipboard_cut: false,
        store_all: Vec::new(),
    }));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Nanuk Files")
        .default_width(890)
        .default_height(550)
        .build();

    let header = adw::HeaderBar::new();
    let btn_back = gtk::Button::from_icon_name("go-previous-symbolic");
    let btn_fwd = gtk::Button::from_icon_name("go-next-symbolic");
    let btn_up = gtk::Button::from_icon_name("go-up-symbolic");
    let btn_home = gtk::Button::from_icon_name("go-home-symbolic");
    btn_back.set_tooltip_text(Some("Atrás"));
    btn_fwd.set_tooltip_text(Some("Adelante"));
    btn_up.set_tooltip_text(Some("Subir"));
    btn_home.set_tooltip_text(Some("Inicio"));

    let path_entry = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text("/ruta/a/carpeta — Enter para ir")
        .build();
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Filtrar…")
        .width_request(180)
        .build();
    let btn_view = gtk::Button::from_icon_name("view-list-symbolic");
    btn_view.set_tooltip_text(Some("Alternar vista lista/cuadrícula"));

    let menu = gio::Menu::new();
    menu.append(Some("Carpeta nueva"), Some("win.mkdir"));
    menu.append(Some("Archivo nuevo"), Some("win.touch"));
    menu.append(Some("Abrir terminal aquí"), Some("win.terminal"));
    menu.append(Some("Mostrar ocultos"), Some("win.toggle-hidden"));
    menu.append(Some("Pegar"), Some("win.paste"));
    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .build();

    header.pack_start(&btn_back);
    header.pack_start(&btn_fwd);
    header.pack_start(&btn_up);
    header.pack_start(&btn_home);
    header.set_title_widget(Some(&path_entry));
    header.pack_end(&menu_btn);
    header.pack_end(&btn_view);
    header.pack_end(&search);

    let store = gio::ListStore::new::<FileItem>();
    let selection = gtk::MultiSelection::new(Some(store.clone()));

    let list_view =
        gtk::ListView::new(Some(selection.clone()), None::<gtk::SignalListItemFactory>);
    list_view.set_factory(Some(&list_factory()));
    list_view.set_show_separators(true);

    let grid_view =
        gtk::GridView::new(Some(selection.clone()), None::<gtk::SignalListItemFactory>);
    grid_view.set_factory(Some(&grid_factory()));
    grid_view.set_max_columns(8);
    grid_view.set_min_columns(2);

    let stack = gtk::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    stack.add_named(
        &gtk::ScrolledWindow::builder().child(&list_view).build(),
        Some("list"),
    );
    stack.add_named(
        &gtk::ScrolledWindow::builder().child(&grid_view).build(),
        Some("grid"),
    );
    stack.set_visible_child_name("grid");

    let status = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .margin_start(10)
        .margin_end(10)
        .margin_top(4)
        .margin_bottom(4)
        .build();

    let sidebar = build_sidebar(state.clone());
    let split = gtk::Paned::new(gtk::Orientation::Horizontal);
    split.set_start_child(Some(&sidebar));
    split.set_end_child(Some(&stack));
    split.set_position(190);

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 0);
    vbox.append(&header);
    vbox.append(&split);
    vbox.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    vbox.append(&status);
    window.set_content(Some(&vbox));

    let ui = Ui {
        store: store.clone(),
        status: status.clone(),
        path_entry: path_entry.clone(),
        back: btn_back.clone(),
        fwd: btn_fwd.clone(),
    };

    let win_for_refresh = window.clone();
    let refresh: Rc<dyn Fn()> = {
        let st = state.clone();
        let ui = ui.clone();
        Rc::new(move || refresh_dir(&st, &ui, &win_for_refresh))
    };

    add_actions(&window, &state, &refresh);

    {
        let st = state.clone();
        let r = refresh.clone();
        btn_back.connect_clicked(move |_| {
            navigate_rel(&st, -1);
            r();
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        btn_fwd.connect_clicked(move |_| {
            navigate_rel(&st, 1);
            r();
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        btn_up.connect_clicked(move |_| {
            let parent = st.borrow().current.parent().map(|p| p.to_path_buf());
            if let Some(p) = parent {
                navigate_to(&st, p);
                r();
            }
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        btn_home.connect_clicked(move |_| {
            navigate_to(&st, home_dir());
            r();
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let win = window.clone();
        path_entry.connect_activate(move |e| {
            let p = PathBuf::from(shellexpand(&e.text().to_string()));
            if p.is_dir() {
                navigate_to(&st, p);
                r();
            } else {
                show_error(&win, &format!("No existe: {}", p.display()));
            }
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        search.connect_search_changed(move |e| {
            st.borrow_mut().query = e.text().to_string();
            r();
        });
    }
    {
        let st = state.clone();
        let stack_c = stack.clone();
        let btn_c = btn_view.clone();
        btn_view.connect_clicked(move |_| {
            let mut s = st.borrow_mut();
            s.grid_mode = !s.grid_mode;
            stack_c.set_visible_child_name(if s.grid_mode { "grid" } else { "list" });
            btn_c.set_icon_name(if s.grid_mode {
                "view-list-symbolic"
            } else {
                "view-grid-symbolic"
            });
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let win = window.clone();
        list_view.connect_activate(move |v, pos| {
            let sel = v.model().and_downcast::<gtk::MultiSelection>().unwrap();
            activate_item(&st, &win, &sel, pos, &r);
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let win = window.clone();
        grid_view.connect_activate(move |v, pos| {
            let sel = v.model().and_downcast::<gtk::MultiSelection>().unwrap();
            activate_item(&st, &win, &sel, pos, &r);
        });
    }
    {
        let st = state.clone();
        let win = window.clone();
        let r = refresh.clone();
        let sel = selection.clone();
        let gesture = gtk::GestureClick::builder().button(3).build();
        gesture.connect_pressed(move |g, _, x, y| {
            if let Some(w) = g.widget() {
                show_context_menu(&w, &st, &win, &sel, &r, x, y);
            }
        });
        list_view.add_controller(gesture);
    }
    {
        let st = state.clone();
        let win = window.clone();
        let r = refresh.clone();
        let sel = selection.clone();
        let gesture = gtk::GestureClick::builder().button(3).build();
        gesture.connect_pressed(move |g, _, x, y| {
            if let Some(w) = g.widget() {
                show_context_menu(&w, &st, &win, &sel, &r, x, y);
            }
        });
        grid_view.add_controller(gesture);
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let win = window.clone();
        let sel = selection.clone();
        let key = gtk::EventControllerKey::new();
        key.connect_key_pressed(move |_, keyval, _, _| {
            use gtk::gdk::Key;
            if keyval == Key::Delete || keyval == Key::KP_Delete {
                trash_selection(&st, &win, &sel);
                r();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(key);
    }

    refresh();
    window.present();
}

fn activate_item(
    state: &Rc<RefCell<State>>,
    win: &adw::ApplicationWindow,
    sel: &gtk::MultiSelection,
    pos: u32,
    refresh: &Rc<dyn Fn()>,
) {
    if let Some(obj) = sel.item(pos) {
        if let Ok(fi) = obj.downcast::<FileItem>() {
            let p = PathBuf::from(fi.path());
            if fi.is_dir() {
                navigate_to(state, p);
                refresh();
            } else if let Err(e) = ops::open_with_default(&p) {
                show_error(win, &format!("No se pudo abrir:\n{e:#}"));
            }
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"))
}

fn shellexpand(t: &str) -> String {
    if let Some(rest) = t.strip_prefix('~') {
        format!("{}{}", home_dir().display(), rest)
    } else {
        t.to_string()
    }
}

fn navigate_to(state: &Rc<RefCell<State>>, p: PathBuf) {
    let mut s = state.borrow_mut();
    let pos = s.hist_pos;
    s.history.truncate(pos.saturating_add(1));
    s.history.push(p.clone());
    s.hist_pos = s.history.len() - 1;
    s.current = p;
    s.query.clear();
}

fn navigate_rel(state: &Rc<RefCell<State>>, delta: isize) {
    let mut s = state.borrow_mut();
    let n = s.hist_pos as isize + delta;
    if n >= 0 && (n as usize) < s.history.len() {
        s.hist_pos = n as usize;
        s.current = s.history[s.hist_pos].clone();
    }
}

fn filtered_sorted(s: &State) -> Vec<CachedEntry> {
    let q = s.query.to_lowercase();
    let mut v: Vec<CachedEntry> = s
        .store_all
        .iter()
        .filter(|c| {
            (s.show_hidden || !c.item.is_hidden())
                && (q.is_empty() || c.item.name().to_lowercase().contains(&q))
        })
        .cloned()
        .collect();
    v.sort_by(|a, b| {
        if a.item.is_dir() != b.item.is_dir() {
            return b.item.is_dir().cmp(&a.item.is_dir());
        }
        a.item
            .name()
            .to_lowercase()
            .cmp(&b.item.name().to_lowercase())
    });
    v
}

fn refresh_dir(state: &Rc<RefCell<State>>, ui: &Ui, win: &adw::ApplicationWindow) {
    let dir = state.borrow().current.clone();
    ui.path_entry.set_text(&dir.display().to_string());
    ui.back
        .set_sensitive(state.borrow().hist_pos > 0);
    ui.fwd
        .set_sensitive(state.borrow().hist_pos + 1 < state.borrow().history.len());
    match ops::list_dir(&dir) {
        Ok(entries) => {
            let mut all = Vec::with_capacity(entries.len());
            for e in entries {
                let size_text = if e.is_dir {
                    String::from("—")
                } else {
                    ops::human_size(e.size)
                };
                all.push(CachedEntry {
                    item: FileItem::new(
                        &e.name,
                        &e.path.display().to_string(),
                        &size_text,
                        e.size,
                        &ops::human_time(e.modified),
                        &e.perms,
                        e.is_dir,
                        e.hidden,
                        e.icon,
                    ),
                });
            }
            state.borrow_mut().store_all = all;
            let vis = filtered_sorted(&state.borrow());
            ui.store.remove_all();
            for c in &vis {
                ui.store.append(&c.item);
            }
            let ndir = vis.iter().filter(|c| c.item.is_dir()).count();
            ui.status.set_text(&format!(
                "{}  ·  {} carpetas, {} archivos",
                dir.display(),
                ndir,
                vis.len() - ndir
            ));
        }
        Err(e) => {
            let msg = format!("No se pudo leer {}:\n{e:#}", dir.display());
            if ops::is_permission_error(&format!("{e:#}")) {
                ask_admin(
                    win,
                    "Se necesita permiso de administrador",
                    &format!("{msg}\n\n¿Reintentar como administrador? Se te pedirá tu contraseña."),
                    "delete",
                    vec![dir],
                );
            } else {
                show_error(win, &msg);
            }
        }
    }
}

fn selected_paths(sel: &gtk::MultiSelection) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for i in 0..sel.n_items() {
        if sel.is_selected(i) {
            if let Some(o) = sel.item(i) {
                if let Ok(fi) = o.downcast::<FileItem>() {
                    out.push(PathBuf::from(fi.path()));
                }
            }
        }
    }
    out
}

fn short_names(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn trash_selection(
    _state: &Rc<RefCell<State>>,
    win: &adw::ApplicationWindow,
    sel: &gtk::MultiSelection,
) {
    let paths = selected_paths(sel);
    if paths.is_empty() {
        return;
    }
    let failed = ops::trash_paths(&paths);
    if failed.is_empty() {
        return;
    }
    let perm: Vec<PathBuf> = failed
        .iter()
        .filter(|(_, m)| ops::is_permission_error(m))
        .map(|(p, _)| p.clone())
        .collect();
    if !perm.is_empty() && perm.len() == failed.len() {
        ask_admin(
            win,
            "Se necesita permiso de administrador",
            &format!(
                "Sin permiso para mover a la papelera:\n{}\n\n¿Borrar definitivamente como administrador?",
                short_names(&perm)
            ),
            "delete",
            perm,
        );
    } else {
        show_error(win, "No se pudo mover a la papelera algunos archivos.");
    }
}

fn delete_perm_selection(
    _state: &Rc<RefCell<State>>,
    win: &adw::ApplicationWindow,
    sel: &gtk::MultiSelection,
    refresh: &Rc<dyn Fn()>,
) {
    let paths = selected_paths(sel);
    if paths.is_empty() {
        return;
    }
    let dlg = gtk::MessageDialog::new(
        Some(win),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Question,
        gtk::ButtonsType::OkCancel,
        &format!(
            "Se borrarán {} elementos. No se puede deshacer.\n¿Continuar?",
            paths.len()
        ),
    );
    let win_c = win.clone();
    let r = refresh.clone();
    dlg.connect_response(move |d, resp| {
        d.destroy();
        if resp == gtk::ResponseType::Ok {
            let failed = ops::delete_permanent(&paths);
            if failed.is_empty() {
                r();
                return;
            }
            let perm: Vec<PathBuf> = failed
                .iter()
                .filter(|(_, m)| ops::is_permission_error(m))
                .map(|(p, _)| p.clone())
                .collect();
            if !perm.is_empty() {
                ask_admin(
                    &win_c,
                    "Se necesita permiso de administrador",
                    &format!(
                        "Sin permiso para borrar:\n{}\n\n¿Reintentar como administrador?",
                        short_names(&perm)
                    ),
                    "delete",
                    perm,
                );
                r();
            } else {
                show_error(&win_c, "No se pudo borrar.");
            }
        }
    });
    dlg.show();
}

fn ask_admin(
    win: &adw::ApplicationWindow,
    heading: &str,
    body: &str,
    op: &str,
    paths: Vec<PathBuf>,
) {
    let dlg = gtk::MessageDialog::new(
        Some(win),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Question,
        gtk::ButtonsType::OkCancel,
        &format!("{heading}\n\n{body}"),
    );
    dlg.set_title(Some("Nanuk Files — sudo"));
    let win_c = win.clone();
    let op = op.to_string();
    dlg.connect_response(move |d, resp| {
        d.destroy();
        if resp == gtk::ResponseType::Ok {
            let args: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            match ops::run_as_admin(&op, &args) {
                Ok(()) => show_info(&win_c, "Operación completada como administrador."),
                Err(e) => show_error(&win_c, &format!("{e:#}")),
            }
        }
    });
    dlg.show();
}

fn show_error(win: &adw::ApplicationWindow, msg: &str) {
    let dlg = gtk::MessageDialog::new(
        Some(win),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Error,
        gtk::ButtonsType::Close,
        msg,
    );
    dlg.connect_response(|d, _| d.destroy());
    dlg.show();
}

fn show_info(win: &adw::ApplicationWindow, msg: &str) {
    let dlg = gtk::MessageDialog::new(
        Some(win),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Info,
        gtk::ButtonsType::Close,
        msg,
    );
    dlg.connect_response(|d, _| d.destroy());
    dlg.show();
}

fn show_props(win: &adw::ApplicationWindow, paths: &[PathBuf]) {
    if paths.len() != 1 {
        return;
    }
    let p = &paths[0];
    let body = match std::fs::symlink_metadata(p) {
        Ok(m) => {
            let kind = if m.file_type().is_symlink() {
                "enlace simbólico"
            } else if m.is_dir() {
                "carpeta"
            } else {
                "archivo"
            };
            format!(
                "Nombre: {}\nTipo: {kind}\nTamaño: {}\nRuta: {}",
                p.file_name().unwrap_or_default().to_string_lossy(),
                ops::human_size(m.len() as i64),
                p.display()
            )
        }
        Err(e) => format!("No se pudo leer: {e}"),
    };
    let dlg = gtk::MessageDialog::new(
        Some(win),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Info,
        gtk::ButtonsType::Close,
        &body,
    );
    dlg.set_title(Some("Propiedades"));
    dlg.connect_response(|d, _| d.destroy());
    dlg.show();
}

fn build_sidebar(state: Rc<RefCell<State>>) -> gtk::Widget {
    let places = sidebar_places();
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    for (label, _) in &places {
        let row = gtk::ListBoxRow::new();
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        b.set_margin_start(10);
        b.set_margin_end(10);
        b.set_margin_top(6);
        b.set_margin_bottom(6);
        b.append(&gtk::Image::from_icon_name(icon_for(label)));
        let l = gtk::Label::new(Some(label));
        l.set_halign(gtk::Align::Start);
        l.set_hexpand(true);
        b.append(&l);
        row.set_child(Some(&b));
        list.append(&row);
    }
    let sw = gtk::ScrolledWindow::builder().width_request(190).build();
    sw.set_child(Some(&list));
    let st = state.clone();
    let paths: Rc<Vec<String>> = Rc::new(places.into_iter().map(|(_, p)| p).collect());
    list.connect_row_activated(move |_, row| {
        let idx = row.index() as usize;
        if let Some(p) = paths.get(idx) {
            let pb = PathBuf::from(p);
            if pb.is_dir() {
                navigate_to(&st, pb);
            }
        }
    });
    sw.upcast()
}

fn icon_for(label: &str) -> &str {
    match label {
        "Inicio" => "go-home-symbolic",
        "Documentos" => "folder-documents-symbolic",
        "Descargas" => "folder-download-symbolic",
        "Raíz /" => "drive-harddisk-symbolic",
        _ => "folder-symbolic",
    }
}

fn sidebar_places() -> Vec<(&'static str, String)> {
    let h = home_dir().display().to_string();
    vec![
        ("Inicio", h.clone()),
        ("Documentos", format!("{h}/Documentos")),
        ("Descargas", format!("{h}/Descargas")),
        ("Raíz /", String::from("/")),
        ("/etc", String::from("/etc")),
        ("/usr", String::from("/usr")),
        ("/var/log", String::from("/var/log")),
    ]
}

fn list_factory() -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(|_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.set_margin_start(8);
        row.set_margin_end(8);
        row.set_margin_top(4);
        row.set_margin_bottom(4);
        let icon = gtk::Image::new();
        icon.set_pixel_size(24);
        let name = gtk::Label::new(None);
        name.set_halign(gtk::Align::Start);
        name.set_hexpand(true);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let size = gtk::Label::new(None);
        size.set_width_chars(10);
        size.set_halign(gtk::Align::End);
        let modified = gtk::Label::new(None);
        modified.set_width_chars(17);
        modified.set_halign(gtk::Align::End);
        let perms = gtk::Label::new(None);
        perms.set_width_chars(10);
        perms.set_halign(gtk::Align::End);
        perms.add_css_class("monospace");
        row.append(&icon);
        row.append(&name);
        row.append(&size);
        row.append(&modified);
        row.append(&perms);
        item.set_child(Some(&row));
    });
    f.connect_bind(|_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let fi = item.item().and_downcast::<FileItem>().unwrap();
        let row = item.child().and_downcast::<gtk::Box>().unwrap();
        let icon = row.first_child().and_downcast::<gtk::Image>().unwrap();
        let name = icon
            .next_sibling()
            .and_downcast::<gtk::Label>()
            .unwrap();
        let size = name.next_sibling().and_downcast::<gtk::Label>().unwrap();
        let modified = size.next_sibling().and_downcast::<gtk::Label>().unwrap();
        let perms = modified
            .next_sibling()
            .and_downcast::<gtk::Label>()
            .unwrap();
        if let Some(ic) = fi.icon() {
            icon.set_from_gicon(&ic);
        } else if fi.is_dir() {
            icon.set_icon_name(Some("folder-symbolic"));
        } else {
            icon.set_icon_name(Some("text-x-generic-symbolic"));
        }
        name.set_text(&fi.name());
        size.set_text(&fi.size_text());
        modified.set_text(&fi.modified());
        perms.set_text(&fi.perms());
    });
    f
}

fn grid_factory() -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(|_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        b.set_margin_start(8);
        b.set_margin_end(8);
        b.set_margin_top(8);
        b.set_margin_bottom(8);
        let icon = gtk::Image::new();
        icon.set_pixel_size(48);
        let name = gtk::Label::new(None);
        name.set_wrap(true);
        name.set_max_width_chars(14);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_justify(gtk::Justification::Center);
        b.append(&icon);
        b.append(&name);
        item.set_child(Some(&b));
    });
    f.connect_bind(|_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let fi = item.item().and_downcast::<FileItem>().unwrap();
        let b = item.child().and_downcast::<gtk::Box>().unwrap();
        let icon = b.first_child().and_downcast::<gtk::Image>().unwrap();
        let name = b.last_child().and_downcast::<gtk::Label>().unwrap();
        if let Some(ic) = fi.icon() {
            icon.set_from_gicon(&ic);
        } else if fi.is_dir() {
            icon.set_icon_name(Some("folder-symbolic"));
        } else {
            icon.set_icon_name(Some("text-x-generic-symbolic"));
        }
        name.set_text(&fi.name());
    });
    f
}

fn show_context_menu(
    parent: &gtk::Widget,
    state: &Rc<RefCell<State>>,
    win: &adw::ApplicationWindow,
    sel: &gtk::MultiSelection,
    refresh: &Rc<dyn Fn()>,
    x: f64,
    y: f64,
) {
    let paths = selected_paths(sel);
    let pop = gtk::Popover::new();
    pop.set_parent(parent);
    pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    let vb = gtk::Box::new(gtk::Orientation::Vertical, 0);
    vb.set_margin_start(4);
    vb.set_margin_end(4);
    vb.set_margin_top(4);
    vb.set_margin_bottom(4);

    let add_btn = |label: &str, cb: Box<dyn Fn()>| {
        let b = gtk::Button::with_label(label);
        b.set_halign(gtk::Align::Fill);
        let pop_c = pop.clone();
        b.connect_clicked(move |_| {
            pop_c.popdown();
            cb();
        });
        vb.append(&b);
    };

    if paths.len() == 1 {
        let st = state.clone();
        let win_c = win.clone();
        let r = refresh.clone();
        let p = paths[0].clone();
        add_btn(
            "Abrir",
            Box::new(move || {
                if p.is_dir() {
                    navigate_to(&st, p.clone());
                    r();
                } else if let Err(e) = ops::open_with_default(&p) {
                    show_error(&win_c, &format!("No se pudo abrir:\n{e:#}"));
                }
            }),
        );
        let st = state.clone();
        let win_c = win.clone();
        let r = refresh.clone();
        let p = paths[0].clone();
        add_btn(
            "Renombrar…",
            Box::new(move || prompt_rename(&st, &win_c, &p, &r)),
        );
    }
    if !paths.is_empty() {
        let st = state.clone();
        let p = paths.clone();
        add_btn(
            "Copiar",
            Box::new(move || {
                st.borrow_mut().clipboard = p.clone();
                st.borrow_mut().clipboard_cut = false;
            }),
        );
        let st = state.clone();
        let p = paths.clone();
        add_btn(
            "Cortar",
            Box::new(move || {
                st.borrow_mut().clipboard = p.clone();
                st.borrow_mut().clipboard_cut = true;
            }),
        );
        let st = state.clone();
        let win_c = win.clone();
        let sel_c = sel.clone();
        add_btn(
            "Mover a la papelera",
            Box::new(move || trash_selection(&st, &win_c, &sel_c)),
        );
        let st = state.clone();
        let win_c = win.clone();
        let r = refresh.clone();
        let sel_c = sel.clone();
        add_btn(
            "Borrar definitivamente…",
            Box::new(move || delete_perm_selection(&st, &win_c, &sel_c, &r)),
        );
        let win_c = win.clone();
        add_btn(
            "Propiedades",
            Box::new(move || show_props(&win_c, &paths)),
        );
    } else {
        let st = state.clone();
        let win_c = win.clone();
        let r = refresh.clone();
        add_btn(
            "Pegar",
            Box::new(move || do_paste(&st, &win_c, &r)),
        );
        let st = state.clone();
        let win_c = win.clone();
        let r = refresh.clone();
        add_btn(
            "Carpeta nueva",
            Box::new(move || prompt_mkdir(&st, &win_c, &r)),
        );
    }
    pop.set_child(Some(&vb));
    pop.popup();
}

fn do_paste(state: &Rc<RefCell<State>>, win: &adw::ApplicationWindow, refresh: &Rc<dyn Fn()>) {
    let (cb, cut, dest) = {
        let s = state.borrow();
        (s.clipboard.clone(), s.clipboard_cut, s.current.clone())
    };
    if cb.is_empty() {
        return;
    }
    let op = if cut { "move" } else { "copy" };
    let mut failed: Vec<(PathBuf, String)> = Vec::new();
    if cut {
        for src in &cb {
            let target = dest.join(src.file_name().unwrap_or_default());
            if let Err(e) = std::fs::rename(src, &target) {
                failed.push((src.clone(), e.to_string()));
            }
        }
    } else {
        for src in &cb {
            let target = dest.join(src.file_name().unwrap_or_default());
            if let Err(e) = copy_recursive(src, &target) {
                failed.push((src.clone(), e.to_string()));
            }
        }
    }
    if failed.is_empty() {
        if cut {
            state.borrow_mut().clipboard.clear();
        }
        refresh();
        return;
    }
    let perm: Vec<PathBuf> = failed
        .iter()
        .filter(|(_, m)| ops::is_permission_error(m))
        .map(|(p, _)| p.clone())
        .collect();
    if !perm.is_empty() {
        let mut v = perm;
        v.push(dest);
        ask_admin(
            win,
            "Se necesita permiso de administrador",
            "Sin permiso para pegar aquí.\n\n¿Reintentar como administrador?",
            op,
            v,
        );
        refresh();
    } else {
        show_error(win, "No se pudo pegar.");
    }
}

fn add_actions(
    window: &adw::ApplicationWindow,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
) {
    let mk = |name: &str| gio::SimpleAction::new(name, None);

    let a_mkdir = mk("mkdir");
    {
        let st = state.clone();
        let win = window.clone();
        let r = refresh.clone();
        a_mkdir.connect_activate(move |_, _| prompt_mkdir(&st, &win, &r));
    }
    window.add_action(&a_mkdir);

    let a_touch = mk("touch");
    {
        let st = state.clone();
        let win = window.clone();
        let r = refresh.clone();
        a_touch.connect_activate(move |_, _| prompt_touch(&st, &win, &r));
    }
    window.add_action(&a_touch);

    let a_term = mk("terminal");
    {
        let st = state.clone();
        let win = window.clone();
        a_term.connect_activate(move |_, _| {
            let d = st.borrow().current.clone();
            if let Err(e) = ops::open_terminal_here(&d) {
                show_error(&win, &format!("{e:#}"));
            }
        });
    }
    window.add_action(&a_term);

    let a_paste = mk("paste");
    {
        let st = state.clone();
        let win = window.clone();
        let r = refresh.clone();
        a_paste.connect_activate(move |_, _| do_paste(&st, &win, &r));
    }
    window.add_action(&a_paste);

    let hidden = gio::SimpleAction::new_stateful("toggle-hidden", None, &false.to_variant());
    {
        let st = state.clone();
        let r = refresh.clone();
        hidden.connect_activate(move |a, _| {
            let cur = st.borrow().show_hidden;
            let next = !cur;
            st.borrow_mut().show_hidden = next;
            a.set_state(&next.to_variant());
            r();
        });
    }
    window.add_action(&hidden);
}

fn prompt_mkdir(state: &Rc<RefCell<State>>, win: &adw::ApplicationWindow, refresh: &Rc<dyn Fn()>) {
    let st = state.clone();
    let win_c = win.clone();
    let r = refresh.clone();
    prompt_name(win, "Carpeta nueva", "Nombre de la carpeta:", "", move |name| {
        let dest = st.borrow().current.join(&name);
        match std::fs::create_dir(&dest) {
            Ok(()) => r(),
            Err(e) if ops::is_permission_error(&e.to_string()) => {
                ask_admin(
                    &win_c,
                    "Se necesita permiso de administrador",
                    "Sin permiso para crear la carpeta.\n\n¿Reintentar como administrador?",
                    "mkdir",
                    vec![dest],
                );
                r();
            }
            Err(e) => show_error(&win_c, &format!("No se pudo crear:\n{e}")),
        }
    });
}

fn prompt_touch(state: &Rc<RefCell<State>>, win: &adw::ApplicationWindow, refresh: &Rc<dyn Fn()>) {
    let st = state.clone();
    let win_c = win.clone();
    let r = refresh.clone();
    prompt_name(win, "Archivo nuevo", "Nombre del archivo:", "", move |name| {
        let dest = st.borrow().current.join(&name);
        match std::fs::write(&dest, b"") {
            Ok(()) => r(),
            Err(e) if ops::is_permission_error(&e.to_string()) => {
                ask_admin(
                    &win_c,
                    "Se necesita permiso de administrador",
                    "Sin permiso para crear el archivo.\n\n¿Reintentar como administrador?",
                    "touch",
                    vec![dest],
                );
                r();
            }
            Err(e) => show_error(&win_c, &format!("No se pudo crear:\n{e}")),
        }
    });
}

fn prompt_rename(
    _state: &Rc<RefCell<State>>,
    win: &adw::ApplicationWindow,
    path: &Path,
    refresh: &Rc<dyn Fn()>,
) {
    let current = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let win_c = win.clone();
    let r = refresh.clone();
    let src = path.to_path_buf();
    prompt_name(
        win,
        "Renombrar",
        "Nuevo nombre:",
        &current,
        move |name| {
            let dest = src
                .parent()
                .unwrap_or(Path::new("/"))
                .join(&name);
            match std::fs::rename(&src, &dest) {
                Ok(()) => r(),
                Err(e) if ops::is_permission_error(&e.to_string()) => {
                    ask_admin(
                        &win_c,
                        "Se necesita permiso de administrador",
                        "Sin permiso para renombrar.\n\n¿Reintentar como administrador?",
                        "rename",
                        vec![src.clone(), dest],
                    );
                    r();
                }
                Err(e) => show_error(&win_c, &format!("No se pudo renombrar:\n{e}")),
            }
        },
    );
}

fn prompt_name<F>(
    win: &adw::ApplicationWindow,
    title: &str,
    label: &str,
    initial: &str,
    cb: F,
) where
    F: Fn(String) + 'static,
{
    let dlg = gtk::Dialog::with_buttons(
        Some(title),
        Some(win),
        gtk::DialogFlags::MODAL,
        &[
            ("Cancelar", gtk::ResponseType::Cancel),
            ("Aceptar", gtk::ResponseType::Accept),
        ],
    );
    let content = dlg.content_area();
    let lbl = gtk::Label::new(Some(label));
    lbl.set_halign(gtk::Align::Start);
    lbl.set_margin_start(12);
    lbl.set_margin_end(12);
    lbl.set_margin_top(12);
    let entry = gtk::Entry::new();
    entry.set_text(initial);
    entry.set_margin_start(12);
    entry.set_margin_end(12);
    entry.set_margin_bottom(12);
    content.append(&lbl);
    content.append(&entry);
    entry.connect_activate({
        let dlg = dlg.clone();
        move |_| dlg.response(gtk::ResponseType::Accept)
    });
    dlg.connect_response(move |d, resp| {
        if resp == gtk::ResponseType::Accept {
            let t = entry.text().to_string();
            d.destroy();
            if !t.trim().is_empty() {
                cb(t.trim().to_string());
            }
        } else {
            d.destroy();
        }
    });
    dlg.show();
}
