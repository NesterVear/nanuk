mod items;
mod ops;
mod preview;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;
use gtk::{gdk_pixbuf, gio, glib};
use gtk::glib::object::ObjectType;
use gtk::glib::variant::ToVariant;

use items::FileItem;

const HELPER_NAME: &str = "org.nanuk.Files.Helper";
const HELPER_PATH: &str = "/org/nanuk/Files/Helper";
const HELPER_IFACE: &str = "org.nanuk.Files.Helper";
const POLKIT_ACTION: &str = "org.nanuk.files.privileged";

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Size,
    Modified,
}

impl SortKey {
    fn as_str(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Size => "size",
            SortKey::Modified => "modified",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        match s {
            "name" => Some(SortKey::Name),
            "size" => Some(SortKey::Size),
            "modified" => Some(SortKey::Modified),
            _ => None,
        }
    }
}

struct AppConfig {
    grid_mode: bool,
    show_hidden: bool,
    sidebar_pos: i32,
    width: i32,
    height: i32,
    sort_key: SortKey,
    sort_desc: bool,
    icon_size: i32,
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            grid_mode: true,
            show_hidden: false,
            sidebar_pos: 240,
            width: 890,
            height: 550,
            sort_key: SortKey::Name,
            sort_desc: false,
            icon_size: 96,
        }
    }
}

struct State {
    current: gio::File,
    history: Vec<gio::File>,
    hist_pos: usize,
    show_hidden: bool,
    query: String,
    grid_mode: bool,
    clipboard: Vec<gio::File>,
    clipboard_cut: bool,
    store_all: Vec<CachedEntry>,
    network: Vec<String>,
    pinned: Vec<String>,
    sort_key: SortKey,
    sort_desc: bool,
    monitor: Option<(String, gio::FileMonitor)>,
    list_cancel: Option<gio::Cancellable>,
    nav_gen: u64,
    icon_size: i32,
    preview: preview::PreviewController,
    volume_monitor: gio::VolumeMonitor,
}

#[derive(Clone)]
struct CachedEntry {
    item: FileItem,
}

#[derive(Clone)]
struct SelectedItem {
    file: gio::File,
    is_dir: bool,
    name: String,
    content_type: String,
    icon: Option<gio::Icon>,
}

#[derive(Clone)]
struct ThumbCache {
    inner: Rc<RefCell<ThumbCacheInner>>,
}

struct ThumbCacheInner {
    entries: HashMap<String, ThumbEntry>,
    bindings: HashMap<usize, ThumbBinding>,
}

enum ThumbEntry {
    Loading,
    Ready(gdk_pixbuf::Pixbuf),
    Failed,
}

struct ThumbBinding {
    image: glib::WeakRef<gtk::Image>,
    key: String,
}

impl ThumbCache {
    fn new() -> Self {
        ThumbCache {
            inner: Rc::new(RefCell::new(ThumbCacheInner {
                entries: HashMap::new(),
                bindings: HashMap::new(),
            })),
        }
    }

    fn bind(&self, image: &gtk::Image, fi: &FileItem, size: i32) {
        let uri = fi.uri();
        let key = thumb_key(&uri, size);
        let ptr = image.as_ptr() as usize;
        let weak = glib::WeakRef::new();
        weak.set(Some(image));
        {
            let mut inner = self.inner.borrow_mut();
            inner.bindings.insert(
                ptr,
                ThumbBinding {
                    image: weak,
                    key: key.clone(),
                },
            );
        }
        if fi.is_dir() || !fi.is_image() {
            return;
        }
        let start_uri = {
            let mut inner = self.inner.borrow_mut();
            match inner.entries.get(&key) {
                Some(ThumbEntry::Ready(pixbuf)) => {
                    image.set_from_pixbuf(Some(pixbuf));
                    return;
                }
                Some(ThumbEntry::Loading) | Some(ThumbEntry::Failed) => return,
                None => {
                    inner.entries.insert(key.clone(), ThumbEntry::Loading);
                    uri
                }
            }
        };
        start_thumb_load(start_uri, key, size, self.clone());
    }
}

fn thumb_key(uri: &str, size: i32) -> String {
    format!("{uri}|{size}")
}

fn start_thumb_load(uri: String, key: String, size: i32, cache: ThumbCache) {
    let file = gio::File::for_uri(&uri);
    file.read_async(
        glib::Priority::DEFAULT,
        None::<&gio::Cancellable>,
        move |res| {
            let Ok(stream) = res else {
                finish_thumb(&cache, &key, None);
                return;
            };
            let cache_c = cache.clone();
            let key_c = key.clone();
            gdk_pixbuf::Pixbuf::from_stream_at_scale_async(
                &stream,
                size,
                size,
                true,
                None::<&gio::Cancellable>,
                move |res| {
                    finish_thumb(&cache_c, &key_c, res.ok());
                },
            );
        },
    );
}

fn finish_thumb(cache: &ThumbCache, key: &str, pixbuf: Option<gdk_pixbuf::Pixbuf>) {
    let mut inner = cache.inner.borrow_mut();
    let Some(pixbuf) = pixbuf else {
        inner.entries.insert(key.to_string(), ThumbEntry::Failed);
        return;
    };
    inner
        .entries
        .insert(key.to_string(), ThumbEntry::Ready(pixbuf.clone()));
    let mut dead = Vec::new();
    for (ptr, binding) in inner.bindings.iter() {
        if binding.key != key {
            continue;
        }
        match binding.image.upgrade() {
            Some(image) => image.set_from_pixbuf(Some(&pixbuf)),
            None => dead.push(*ptr),
        }
    }
    for ptr in dead {
        inner.bindings.remove(&ptr);
    }
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--helper") {
        return run_helper();
    }
    if let Some(i) = args.iter().position(|a| a == "--priv-op") {
        return run_priv_op(&args[i + 1..]);
    }
    let app = adw::Application::builder()
        .application_id("org.nanuk.Files")
        .build();
    app.connect_activate(build_ui);
    app.run()
}

fn validate_priv_op(op: &str, paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("faltan rutas".into());
    }
    for p in paths {
        if !p.is_absolute() {
            return Err(format!("ruta no absoluta: {}", p.display()));
        }
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(format!("ruta no permitida: {}", p.display()));
        }
        if p == Path::new("/") {
            return Err("no se permite operar sobre /".into());
        }
    }
    match op {
        "delete" => {
            for p in paths {
                if p.parent().is_none() || p.parent() == Some(Path::new("/")) {
                    return Err(format!(
                        "no se permite borrar {} como administrador",
                        p.display()
                    ));
                }
            }
        }
        "mkdir" | "touch" => {
            if paths.len() != 1 {
                return Err("args inválidos".into());
            }
        }
        "rename" => {
            if paths.len() != 2 {
                return Err("args inválidos".into());
            }
        }
        "move" | "copy" => {
            if paths.len() < 2 {
                return Err("args inválidos".into());
            }
        }
        _ => return Err(format!("operación desconocida: {op}")),
    }
    Ok(())
}

fn apply_priv_op(op: &str, paths: &[PathBuf]) -> Result<(), String> {
    validate_priv_op(op, paths)?;
    match op {
        "delete" => {
            let f = ops::delete_permanent(paths);
            if f.is_empty() {
                Ok(())
            } else {
                Err(f[0].1.clone())
            }
        }
        "mkdir" => std::fs::create_dir_all(&paths[0]).map_err(|e| e.to_string()),
        "touch" => std::fs::write(&paths[0], b"").map_err(|e| e.to_string()),
        "rename" => std::fs::rename(&paths[0], &paths[1]).map_err(|e| e.to_string()),
        "move" => {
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
        }
        "copy" => {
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
        }
        _ => Err(format!("operación desconocida: {op}")),
    }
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
    match apply_priv_op(op, &paths) {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nanuk-files --priv-op: {e}");
            glib::ExitCode::FAILURE
        }
    }
}

const HELPER_XML: &str = r#"<node>
  <interface name="org.nanuk.Files.Helper">
    <method name="Exec">
      <arg type="s" name="op" direction="in"/>
      <arg type="as" name="paths" direction="in"/>
      <arg type="b" name="ok" direction="out"/>
      <arg type="s" name="message" direction="out"/>
    </method>
  </interface>
</node>"#;

fn polkit_authorize(conn: &gio::DBusConnection, sender: &str) -> bool {
    let mut subject_details: HashMap<String, glib::Variant> = HashMap::new();
    subject_details.insert("name".to_string(), sender.to_variant());
    let subject = ("system-bus-name".to_string(), subject_details);
    let details: HashMap<String, String> = HashMap::new();
    let params = (subject, POLKIT_ACTION.to_string(), details, 1u32).to_variant();
    let reply = match conn.call_sync(
        Some("org.freedesktop.PolicyKit1"),
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
        "CheckAuthorization",
        Some(&params),
        None,
        gio::DBusCallFlags::NONE,
        600_000,
        None::<&gio::Cancellable>,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("nanuk-files helper: polkit: {e}");
            return false;
        }
    };
    reply
        .get::<(bool, bool, HashMap<String, String>)>()
        .map(|(authorized, _, _)| authorized)
        .unwrap_or(false)
}

fn run_helper() -> glib::ExitCode {
    let conn = match gio::bus_get_sync(gio::BusType::System, None::<&gio::Cancellable>) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("nanuk-files helper: no se pudo conectar al bus del sistema: {e}");
            return glib::ExitCode::FAILURE;
        }
    };
    let request = (HELPER_NAME.to_string(), 0u32).to_variant();
    if let Err(e) = conn.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&request),
        None,
        gio::DBusCallFlags::NONE,
        5000,
        None::<&gio::Cancellable>,
    ) {
        eprintln!("nanuk-files helper: no se pudo tomar el nombre D-Bus: {e}");
        return glib::ExitCode::FAILURE;
    }
    let node = match gio::DBusNodeInfo::for_xml(HELPER_XML) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("nanuk-files helper: XML inválido: {e}");
            return glib::ExitCode::FAILURE;
        }
    };
    let iface = match node.lookup_interface(HELPER_IFACE) {
        Some(i) => i,
        None => {
            eprintln!("nanuk-files helper: interfaz no encontrada");
            return glib::ExitCode::FAILURE;
        }
    };
    let conn_c = conn.clone();
    let reg = conn
        .register_object(HELPER_PATH, &iface)
        .method_call(move |_conn, sender, _path, _iface, method, params, invocation| {
            if method != "Exec" {
                invocation.return_dbus_error(
                    "org.nanuk.Files.Helper.UnknownMethod",
                    "Método desconocido",
                );
                return;
            }
            let sender = sender.unwrap_or("").to_string();
            let (op, args): (String, Vec<String>) = params.get().unwrap_or_default();
            if !polkit_authorize(&conn_c, &sender) {
                invocation.return_value(Some(
                    &(false, "Permiso denegado.".to_string()).to_variant(),
                ));
                return;
            }
            let paths: Vec<PathBuf> = args.iter().map(PathBuf::from).collect();
            let (ok, msg) = match apply_priv_op(&op, &paths) {
                Ok(()) => (true, String::new()),
                Err(e) => (false, e),
            };
            invocation.return_value(Some(&(ok, msg).to_variant()));
        })
        .build();
    if let Err(e) = reg {
        eprintln!("nanuk-files helper: no se pudo registrar el objeto: {e}");
        return glib::ExitCode::FAILURE;
    }
    let ml = glib::MainLoop::new(None, false);
    ml.run();
    glib::ExitCode::SUCCESS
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

const APP_CSS: &str = r#"
entry { color: #ffffff; caret-color: #9fd8ff; }
entry > text > placeholder, entry placeholder { color: #808080; }
entry selection { background-color: #9fd8ff; color: #000000; }
.path-label { color: #ffffff; padding: 7px 10px; font-size: 11pt; }
.path-label:hover { background-color: #141414; }
.toolbar-box { padding: 6px 8px; }
.toolbar-box entry { border: 1px solid #1a1a1a; }
.toolbar-box entry:focus-within { border-color: #9fd8ff; }
.sidebar-label { font-size: 11pt; }
.sidebar-row:hover { background-color: #141414; }
.grid-caption, .list-caption { font-size: 11pt; }
.copy-toast {
  background-color: #141414;
  border: 1px solid #9fd8ff;
  border-radius: 999px;
  padding: 8px 18px;
  color: #ffffff;
  font-size: 11pt;
}
"#;

fn load_app_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_data(APP_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn icon_button(icon: &str, size: i32, tooltip: &str) -> gtk::Button {
    let img = gtk::Image::builder()
        .icon_name(icon)
        .pixel_size(size)
        .build();
    let b = gtk::Button::new();
    b.set_child(Some(&img));
    b.set_tooltip_text(Some(tooltip));
    b
}

fn set_button_icon(btn: &gtk::Button, icon_name: &str) {
    if let Some(child) = btn.child() {
        if let Some(img) = child.downcast_ref::<gtk::Image>() {
            img.set_icon_name(Some(icon_name));
        }
    }
}

#[derive(Clone)]
struct CopyToast {
    revealer: gtk::Revealer,
    label: gtk::Label,
    generation: Rc<Cell<u64>>,
}

impl CopyToast {
    fn show(&self, cut: bool, count: usize) {
        let gen = self.generation.get().wrapping_add(1);
        self.generation.set(gen);
        let msg = if cut {
            if count == 1 {
                "Cortado: 1 elemento".to_string()
            } else {
                format!("Cortados: {count} elementos")
            }
        } else if count == 1 {
            "Copiado: 1 elemento".to_string()
        } else {
            format!("Copiados: {count} elementos")
        };
        self.label.set_text(&msg);
        self.revealer.set_reveal_child(true);
        let revealer = self.revealer.clone();
        let generation = self.generation.clone();
        glib::timeout_add_local(std::time::Duration::from_millis(1400), move || {
            if generation.get() == gen {
                revealer.set_reveal_child(false);
            }
            glib::ControlFlow::Break
        });
    }
}

#[derive(Clone)]
struct Ui {
    store: gio::ListStore,
    selection: gtk::MultiSelection,
    status: gtk::Label,
    path_entry: gtk::Entry,
    path_label: gtk::Label,
    back: gtk::Button,
    fwd: gtk::Button,
    stack: gtk::Stack,
    list_scroll: gtk::ScrolledWindow,
    grid_scroll: gtk::ScrolledWindow,
    list_view: gtk::ListView,
    grid_view: gtk::GridView,
    btn_view: gtk::Button,
    toast: CopyToast,
}

#[derive(Clone)]
struct Sidebar {
    list: gtk::ListBox,
    split: adw::OverlaySplitView,
}

#[derive(Clone)]
enum SidebarRemove {
    Network(String),
    Pinned(String),
}

fn config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("nanuk-files")
}

fn config_path() -> PathBuf {
    config_dir().join("config.conf")
}

fn load_config() -> AppConfig {
    let mut cfg = AppConfig::default();
    if let Ok(txt) = std::fs::read_to_string(config_path()) {
        for line in txt.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            match k {
                "grid_mode" => cfg.grid_mode = v == "true",
                "show_hidden" => cfg.show_hidden = v == "true",
                "sidebar_pos" => {
                    if let Ok(n) = v.parse() {
                        cfg.sidebar_pos = n;
                    }
                }
                "width" => {
                    if let Ok(n) = v.parse() {
                        if n >= 400 {
                            cfg.width = n;
                        }
                    }
                }
                "height" => {
                    if let Ok(n) = v.parse() {
                        if n >= 300 {
                            cfg.height = n;
                        }
                    }
                }
                "sort_key" => {
                    if let Some(sk) = SortKey::parse(v) {
                        cfg.sort_key = sk;
                    }
                }
                "sort_desc" => cfg.sort_desc = v == "true",
                "icon_size" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.icon_size = n.clamp(64, 160);
                    }
                }
                _ => {}
            }
        }
    }
    cfg
}

fn save_config(
    state: &Rc<RefCell<State>>,
    split: &adw::OverlaySplitView,
    window: &adw::ApplicationWindow,
) {
    let s = state.borrow();
    let body = format!(
        "grid_mode={}\nshow_hidden={}\nsidebar_pos={}\nwidth={}\nheight={}\nsort_key={}\nsort_desc={}\nicon_size={}\n",
        s.grid_mode,
        s.show_hidden,
        (split.sidebar_width_fraction() * 890.0).round() as i32,
        window.width().max(400),
        window.height().max(300),
        s.sort_key.as_str(),
        s.sort_desc,
        s.icon_size,
    );
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, body);
}

fn network_label(uri: &str) -> String {
    let without = uri.split_once("://").map(|(_, r)| r).unwrap_or(uri);
    decode_percent(without.trim_end_matches('/'))
}

fn map_network_scheme(s: &str) -> Option<&'static str> {
    match s.trim().to_ascii_lowercase().as_str() {
        "smb" | "cifs" => Some("smb"),
        "ftp" => Some("ftp"),
        "sftp" => Some("sftp"),
        "dav" | "webdav" => Some("dav"),
        "davs" => Some("davs"),
        "afp" => Some("afp"),
        "nfs" => Some("nfs"),
        _ => None,
    }
}

fn is_network_uri(uri: &str) -> bool {
    uri.split_once("://")
        .and_then(|(s, _)| map_network_scheme(s))
        .is_some()
}

fn network_uri_key(uri: &str) -> String {
    let trimmed = uri.trim_end_matches('/');
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return trimmed.to_string();
    };
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, String::new()),
    };
    let host = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    format!("{scheme}://{host}{path}")
}

fn network_config_path() -> PathBuf {
    config_dir().join("network-locations.txt")
}

fn load_network_locations() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Ok(txt) = std::fs::read_to_string(network_config_path()) {
        for line in txt.lines() {
            let l = line.trim();
            if !l.is_empty() && !l.starts_with('#') && !out.iter().any(|x| x == l) {
                out.push(l.to_string());
            }
        }
    }
    out
}

fn save_network_locations(list: &[String]) {
    let file = network_config_path();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = list.join("\n") + "\n";
    let _ = std::fs::write(file, body);
}

fn pinned_config_path() -> PathBuf {
    config_dir().join("pinned-locations.txt")
}

fn load_pinned_locations() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Ok(txt) = std::fs::read_to_string(pinned_config_path()) {
        for line in txt.lines() {
            let l = line.trim();
            if !l.is_empty() && !l.starts_with('#') && !out.iter().any(|x| x == l) {
                out.push(l.to_string());
            }
        }
    }
    out
}

fn save_pinned_locations(list: &[String]) {
    let file = pinned_config_path();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = list.join("\n") + "\n";
    let _ = std::fs::write(file, body);
}

fn mount_network_uri(m: &gio::Mount) -> Option<String> {
    let root = m.root();
    if let Some(p) = root.path() {
        if let Some(uri) = gvfs_uri(&p.display().to_string()) {
            return Some(uri);
        }
    }
    let uri = root.uri().to_string();
    if is_network_uri(&uri) {
        Some(uri)
    } else {
        None
    }
}

fn network_mounts() -> Vec<String> {
    let mon = gio::VolumeMonitor::get();
    let mut out: Vec<String> = Vec::new();
    for m in mon.mounts() {
        if m.is_shadowed() {
            continue;
        }
        if let Some(uri) = mount_network_uri(&m) {
            if !out.iter().any(|x| network_uri_key(x) == network_uri_key(&uri)) {
                out.push(uri);
            }
        }
    }
    out
}

fn current_network_uris(state: &Rc<RefCell<State>>) -> Vec<String> {
    let mut out = state.borrow().network.clone();
    for uri in network_mounts() {
        if !out
            .iter()
            .any(|u| network_uri_key(u) == network_uri_key(&uri))
        {
            out.push(uri);
        }
    }
    out
}

#[derive(Clone)]
struct RemovableDevice {
    label: String,
    icon: gio::Icon,
    file: Option<gio::File>,
    mount: Option<gio::Mount>,
    volume: Option<gio::Volume>,
}

fn is_media_path(p: &Path) -> bool {
    let s = p.to_string_lossy();
    s.starts_with("/run/media/") || s.starts_with("/media/")
}

fn is_system_mount_path(p: &Path) -> bool {
    let home = home_dir();
    if p == Path::new("/") || home.starts_with(p) {
        return true;
    }
    let s = p.to_string_lossy();
    matches!(
        s.as_ref(),
        "/boot" | "/boot/efi" | "/usr" | "/var" | "/etc" | "/proc" | "/sys" | "/dev"
            | "/tmp" | "/opt" | "/srv" | "/run" | "/run/user"
    ) || s.starts_with("/run/user/")
        || s.starts_with("/proc/")
        || s.starts_with("/sys/")
        || s.starts_with("/dev/")
}

fn is_external_volume_uri(uri: &str) -> bool {
    match uri.split_once("://") {
        Some((scheme, _)) => !scheme.is_empty() && scheme != "file" && !is_network_uri(uri),
        None => false,
    }
}

fn external_volume_uri(volume: &gio::Volume) -> Option<String> {
    let root = volume.activation_root()?;
    let uri = root.uri().to_string();
    if is_external_volume_uri(&uri) {
        Some(uri)
    } else {
        None
    }
}

fn resolve_mount_for_volume(volume: &gio::Volume) -> Option<gio::Mount> {
    if let Some(mount) = volume.get_mount() {
        return Some(mount);
    }
    if external_volume_uri(volume).is_some() {
        if let Some(root) = volume.activation_root() {
            if let Ok(mount) = root.find_enclosing_mount(None::<&gio::Cancellable>) {
                return Some(mount);
            }
        }
    }
    None
}

fn volume_is_removable(volume: &gio::Volume) -> bool {
    if let Some(drive) = volume.drive() {
        if drive.is_removable() || drive.is_media_removable() {
            return true;
        }
    }
    if external_volume_uri(volume).is_some() {
        return true;
    }
    if let Some(mount) = volume.get_mount() {
        if let Some(path) = mount.root().path() {
            return is_media_path(&path) && !is_system_mount_path(&path);
        }
    }
    false
}

fn mount_is_removable(mount: &gio::Mount) -> bool {
    if mount.is_shadowed() || mount_network_uri(mount).is_some() {
        return false;
    }
    let root = mount.root();
    let Some(path) = root.path() else {
        return false;
    };
    if is_system_mount_path(&path) {
        return false;
    }
    if is_media_path(&path) {
        return true;
    }
    mount
        .volume()
        .and_then(|v| v.drive())
        .map(|d| d.is_removable() || d.is_media_removable())
        .unwrap_or(false)
}

fn removable_devices() -> Vec<RemovableDevice> {
    let mon = gio::VolumeMonitor::get();
    let mut out: Vec<RemovableDevice> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for volume in mon.volumes() {
        if !volume_is_removable(&volume) {
            continue;
        }
        let external = external_volume_uri(&volume).is_some();
        let mount = resolve_mount_for_volume(&volume);
        let file = mount
            .as_ref()
            .map(|m| m.root())
            .or_else(|| volume.activation_root());
        if !external {
            if let Some(path) = file.as_ref().and_then(|f| f.path()) {
                if is_system_mount_path(&path) {
                    continue;
                }
            }
        }
        let key = match mount.as_ref() {
            Some(m) => m.root().uri().to_string(),
            None => format!(
                "volume:{}:{}",
                volume.name(),
                volume.uuid().map(|u| u.to_string()).unwrap_or_default()
            ),
        };
        if !seen.insert(key) {
            continue;
        }
        out.push(RemovableDevice {
            label: volume.name().to_string(),
            icon: volume.icon(),
            file,
            mount,
            volume: Some(volume),
        });
    }

    for mount in mon.mounts() {
        if !mount_is_removable(&mount) {
            continue;
        }
        let root = mount.root();
        let key = root.uri().to_string();
        if !seen.insert(key) {
            continue;
        }
        let volume = mount.volume();
        let label = volume
            .as_ref()
            .map(|v| v.name().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| mount.name().to_string());
        out.push(RemovableDevice {
            label,
            icon: volume
                .as_ref()
                .map(|v| v.icon())
                .unwrap_or_else(|| mount.icon()),
            file: Some(root),
            mount: Some(mount),
            volume,
        });
    }

    out.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
    out
}

fn open_device<F: FnOnce(gio::File) + 'static>(
    dev: &RemovableDevice,
    win: &adw::ApplicationWindow,
    on_ready: F,
) {
    if let Some(mount) = dev.mount.clone() {
        open_location(mount.root(), win, on_ready);
        return;
    }
    if let Some(volume) = dev.volume.clone() {
        if let Some(mount) = resolve_mount_for_volume(&volume) {
            open_location(mount.root(), win, on_ready);
            return;
        }
        if volume.can_mount() {
            let op = gtk::MountOperation::new(Some(win));
            let win_c = win.clone();
            let vol_c = volume.clone();
            volume.mount(
                gio::MountMountFlags::NONE,
                Some(&op),
                None::<&gio::Cancellable>,
                move |res| match res {
                    Ok(()) => {
                        let file = resolve_mount_for_volume(&vol_c)
                            .map(|m| m.root())
                            .or_else(|| vol_c.activation_root());
                        match file {
                            Some(f) => on_ready(f),
                            None => show_error(&win_c, "No se pudo abrir el dispositivo"),
                        }
                    }
                    Err(e) if e.matches(gio::IOErrorEnum::AlreadyMounted) => {
                        if let Some(f) = resolve_mount_for_volume(&vol_c)
                            .map(|m| m.root())
                            .or_else(|| vol_c.activation_root())
                        {
                            on_ready(f);
                        }
                    }
                    Err(e) => {
                        show_error(&win_c, &format!("No se pudo montar el dispositivo:\n{e}"));
                    }
                },
            );
            return;
        }
    }
    if let Some(file) = dev.file.clone() {
        open_location(file, win, on_ready);
    }
}

fn finish_unmount(
    res: Result<(), glib::Error>,
    label: &str,
    win: &adw::ApplicationWindow,
    sidebar: &Sidebar,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
) {
    if let Err(e) = res {
        show_error(win, &format!("No se pudo desmontar {label}:\n{e}"));
    }
    populate_sidebar(sidebar, state, refresh, win);
    refresh();
}

fn unmount_device(
    dev: &RemovableDevice,
    win: &adw::ApplicationWindow,
    sidebar: &Sidebar,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
) {
    let Some(mount) = dev.mount.clone() else {
        return;
    };
    if let Some(root) = mount.root().path() {
        let cur = state.borrow().current.clone();
        if cur
            .path()
            .map(|p| p == root || p.starts_with(&root))
            .unwrap_or(false)
        {
            navigate_to(state, gio::File::for_path(home_dir()));
            refresh();
        }
    }
    let label = dev.label.clone();
    let op = gtk::MountOperation::new(Some(win));
    if let Some(volume) = dev.volume.clone().filter(|v| v.can_eject()) {
        let win_c = win.clone();
        let sb = sidebar.clone();
        let st = state.clone();
        let r = refresh.clone();
        volume.eject_with_operation(
            gio::MountUnmountFlags::NONE,
            Some(&op),
            None::<&gio::Cancellable>,
            move |res| finish_unmount(res, &label, &win_c, &sb, &st, &r),
        );
    } else {
        let win_c = win.clone();
        let sb = sidebar.clone();
        let st = state.clone();
        let r = refresh.clone();
        mount.unmount_with_operation(
            gio::MountUnmountFlags::NONE,
            Some(&op),
            None::<&gio::Cancellable>,
            move |res| finish_unmount(res, &label, &win_c, &sb, &st, &r),
        );
    }
}

fn find_mount_for_uri(uri: &str) -> Option<gio::Mount> {
    let base = network_uri_key(uri);
    let mon = gio::VolumeMonitor::get();
    for m in mon.mounts() {
        let Some(root_uri) = mount_network_uri(&m) else {
            continue;
        };
        let root = network_uri_key(&root_uri);
        if root == base || base.starts_with(&format!("{root}/")) {
            return Some(m);
        }
    }
    None
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn encode_uri_path_segment(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            out.push_str(&s[i..i + 3]);
            i += 3;
            continue;
        }
        let b = bytes[i];
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
        i += 1;
    }
    out
}

fn build_network_uri(
    default_scheme: &str,
    host_input: &str,
    share_input: &str,
    user_input: &str,
) -> Result<String, String> {
    let mut input = host_input.trim().to_string();
    if input.is_empty() {
        return Err("Falta el servidor.".into());
    }
    let mut scheme = map_network_scheme(default_scheme)
        .unwrap_or("smb")
        .to_string();

    if input.contains('\\') {
        input = input.replace('\\', "/");
    }
    input = input.trim_start_matches('/').to_string();
    if input.is_empty() {
        return Err("Falta el servidor.".into());
    }

    if let Some((maybe_scheme, rest)) = input.split_once("://") {
        if let Some(mapped) = map_network_scheme(maybe_scheme) {
            scheme = mapped.to_string();
        }
        input = rest.trim_start_matches('/').to_string();
    }
    if input.is_empty() {
        return Err("Falta el servidor.".into());
    }

    let (authority, typed_path) = match input.split_once('/') {
        Some((a, p)) => (a.to_string(), p.trim_matches('/').to_string()),
        None => (input.clone(), String::new()),
    };
    let mut user = user_input.trim().to_string();
    let host = match authority.rsplit_once('@') {
        Some((u, h)) => {
            if user.is_empty() {
                user = decode_percent(u);
            }
            h.to_string()
        }
        None => authority,
    };
    let host = host.trim();
    if host.is_empty() {
        return Err("Falta el servidor.".into());
    }

    let share_field = share_input.trim().trim_matches('/').to_string();
    let path = match (typed_path.is_empty(), share_field.is_empty()) {
        (true, true) => String::new(),
        (true, false) => share_field,
        (false, true) => typed_path,
        (false, false) => format!("{typed_path}/{share_field}"),
    };

    let mut uri = format!("{scheme}://");
    if !user.is_empty() {
        uri.push_str(&encode_uri_component(&user));
        uri.push('@');
    }
    uri.push_str(host);
    if !path.is_empty() {
        let parts: Vec<String> = path
            .split('/')
            .filter(|p| !p.is_empty())
            .map(encode_uri_component)
            .collect();
        if !parts.is_empty() {
            uri.push('/');
            uri.push_str(&parts.join("/"));
        }
    }
    Ok(uri)
}

fn normalize_network_uri(text: &str) -> Option<String> {
    let t = text.trim();
    let (scheme_part, rest) = t.split_once("://")?;
    let scheme = map_network_scheme(scheme_part)?;
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a.trim(), Some(p)),
        None => (rest.trim(), None),
    };
    if authority.is_empty() {
        return None;
    }
    let mut out = format!("{scheme}://{authority}");
    if let Some(p) = path {
        out.push('/');
        out.push_str(
            &p.split('/')
                .map(encode_uri_path_segment)
                .collect::<Vec<_>>()
                .join("/"),
        );
    }
    Some(out)
}

fn run_bg<F, T>(work: F, done: impl FnOnce(T) + 'static)
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    let done = Rc::new(RefCell::new(Some(done)));
    glib::timeout_add_local(std::time::Duration::from_millis(25), move || {
        match rx.try_recv() {
            Ok(v) => {
                if let Some(cb) = done.borrow_mut().take() {
                    cb(v);
                }
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        }
    });
}

fn build_ui(app: &adw::Application) {
    load_app_css();
    let cfg = load_config();
    let home_file = gio::File::for_path(home_dir());
    let state = Rc::new(RefCell::new(State {
        current: home_file.clone(),
        history: vec![home_file],
        hist_pos: 0,
        show_hidden: cfg.show_hidden,
        query: String::new(),
        grid_mode: cfg.grid_mode,
        clipboard: Vec::new(),
        clipboard_cut: false,
        store_all: Vec::new(),
        network: load_network_locations(),
        pinned: load_pinned_locations(),
        sort_key: cfg.sort_key,
        sort_desc: cfg.sort_desc,
        monitor: None,
        list_cancel: None,
        nav_gen: 0,
        icon_size: cfg.icon_size,
        preview: preview::PreviewController::new(),
        volume_monitor: gio::VolumeMonitor::get(),
    }));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Nanuk Files")
        .default_width(cfg.width)
        .default_height(cfg.height)
        .build();

    let header = adw::HeaderBar::new();
    let btn_sidebar = gtk::ToggleButton::new();
    btn_sidebar.set_child(Some(
        &gtk::Image::builder()
            .icon_name("sidebar-show-symbolic")
            .pixel_size(22)
            .build(),
    ));
    btn_sidebar.set_tooltip_text(Some("Mostrar/ocultar barra lateral"));
    btn_sidebar.set_active(true);
    let btn_back = icon_button("go-previous-symbolic", 22, "Atrás (Alt+Izquierda)");
    let btn_fwd = icon_button("go-next-symbolic", 22, "Adelante (Alt+Derecha)");
    let btn_up = icon_button("go-up-symbolic", 22, "Subir (Alt+Arriba)");
    let btn_home = icon_button("go-home-symbolic", 22, "Inicio");
    let header_title = gtk::Label::new(Some("Nanuk Files"));
    header_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    header_title.add_css_class("title");

    let path_entry = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text("Ruta o smb://servidor/recurso — Enter para ir")
        .build();
    let path_label = gtk::Label::builder()
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::Center)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .single_line_mode(true)
        .build();
    path_label.add_css_class("path-label");
    path_label.set_tooltip_text(Some("Clic para editar la ruta (Ctrl+L)"));
    let path_stack = gtk::Stack::new();
    path_stack.set_hexpand(true);
    path_stack.add_named(&path_label, Some("label"));
    path_stack.add_named(&path_entry, Some("entry"));
    path_stack.set_visible_child_name("label");

    let search = gtk::SearchEntry::builder()
        .placeholder_text("Filtrar…")
        .width_request(150)
        .build();
    let btn_view = icon_button(
        if cfg.grid_mode {
            "view-list-symbolic"
        } else {
            "view-grid-symbolic"
        },
        22,
        "Alternar vista lista/cuadrícula",
    );

    let options_menu = gio::Menu::new();
    options_menu.append(Some("Carpeta nueva"), Some("win.mkdir"));
    options_menu.append(Some("Archivo nuevo"), Some("win.touch"));
    options_menu.append(Some("Vista previa"), Some("win.preview"));
    options_menu.append(Some("Abrir terminal aquí"), Some("win.terminal"));
    options_menu.append(Some("Conectar a servidor…"), Some("win.connect-network"));
    options_menu.append(Some("Pegar"), Some("win.paste"));
    let opts_section = gio::Menu::new();
    opts_section.append(Some("Mostrar archivos ocultos"), Some("win.toggle-hidden"));
    opts_section.append(
        Some("Alternar vista lista/cuadrícula"),
        Some("win.toggle-view"),
    );
    let icons_menu = gio::Menu::new();
    icons_menu.append(Some("Grandes (80 px)"), Some("win.icon-80"));
    icons_menu.append(Some("Muy grandes (96 px)"), Some("win.icon-96"));
    icons_menu.append(Some("Enormes (112 px)"), Some("win.icon-112"));
    opts_section.append_submenu(Some("Tamaño de iconos"), &icons_menu);
    let sort_menu = gio::Menu::new();
    sort_menu.append(Some("Por nombre"), Some("win.sort-name"));
    sort_menu.append(Some("Por tamaño"), Some("win.sort-size"));
    sort_menu.append(Some("Por fecha"), Some("win.sort-modified"));
    sort_menu.append(Some("Invertir orden"), Some("win.sort-reverse"));
    opts_section.append_submenu(Some("Ordenar"), &sort_menu);
    options_menu.append_section(None, &opts_section);
    let options_img = gtk::Image::builder()
        .icon_name("emblem-system-symbolic")
        .pixel_size(22)
        .build();
    let options_btn = gtk::MenuButton::builder()
        .menu_model(&options_menu)
        .child(&options_img)
        .tooltip_text("Opciones")
        .build();

    header.pack_start(&btn_sidebar);
    header.pack_start(&btn_back);
    header.pack_start(&btn_fwd);
    header.pack_start(&btn_up);
    header.pack_start(&btn_home);
    header.set_title_widget(Some(&header_title));

    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    toolbar.add_css_class("toolbar-box");
    toolbar.append(&path_stack);
    toolbar.append(&search);
    toolbar.append(&btn_view);
    toolbar.append(&options_btn);

    {
        let stack_c = path_stack.clone();
        let entry_c = path_entry.clone();
        let click = gtk::GestureClick::builder().button(1).build();
        click.connect_released(move |_, _, _, _| {
            stack_c.set_visible_child_name("entry");
            entry_c.grab_focus();
            entry_c.select_region(0, -1);
        });
        path_label.add_controller(click);
    }
    {
        let stack_c = path_stack.clone();
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(move |_| {
            stack_c.set_visible_child_name("label");
        });
        path_entry.add_controller(focus);
    }

    let store = gio::ListStore::new::<FileItem>();
    let selection = gtk::MultiSelection::new(Some(store.clone()));
    let list_icon_size = (cfg.icon_size / 2).max(28);
    let thumbs = ThumbCache::new();

    let list_view =
        gtk::ListView::new(Some(selection.clone()), None::<gtk::SignalListItemFactory>);
    list_view.set_factory(Some(&list_factory(
        selection.clone(),
        list_icon_size,
        thumbs.clone(),
    )));
    list_view.set_show_separators(true);

    let grid_view =
        gtk::GridView::new(Some(selection.clone()), None::<gtk::SignalListItemFactory>);
    grid_view.set_factory(Some(&grid_factory(
        selection.clone(),
        cfg.icon_size,
        thumbs.clone(),
    )));
    grid_view.set_max_columns(8);
    grid_view.set_min_columns(2);

    let stack = gtk::Stack::new();
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    let list_scroll = gtk::ScrolledWindow::builder().child(&list_view).build();
    let grid_scroll = gtk::ScrolledWindow::builder().child(&grid_view).build();
    stack.add_named(&list_scroll, Some("list"));
    stack.add_named(&grid_scroll, Some("grid"));
    stack.set_visible_child_name(if cfg.grid_mode { "grid" } else { "list" });

    let status = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .margin_start(10)
        .margin_end(10)
        .margin_top(4)
        .margin_bottom(4)
        .build();

    let sidebar_list = gtk::ListBox::new();
    sidebar_list.add_css_class("navigation-sidebar");
    sidebar_list.set_selection_mode(gtk::SelectionMode::None);
    let sidebar_sw = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .width_request(200)
        .build();
    sidebar_sw.set_child(Some(&sidebar_list));

    let split = adw::OverlaySplitView::new();
    split.set_sidebar(Some(&sidebar_sw));
    split.set_content(Some(&stack));
    split.set_min_sidebar_width(200.0);
    split.set_max_sidebar_width(340.0);
    let frac = (cfg.sidebar_pos as f64 / 890.0).clamp(0.22, 0.36);
    split.set_sidebar_width_fraction(frac);
    split.set_show_sidebar(true);
    split.set_enable_show_gesture(true);
    split.set_enable_hide_gesture(true);

    let sidebar = Sidebar {
        list: sidebar_list,
        split: split.clone(),
    };

    {
        let split_c = split.clone();
        btn_sidebar.connect_toggled(move |b| {
            split_c.set_show_sidebar(b.is_active());
        });
    }
    {
        let btn_c = btn_sidebar.clone();
        split.connect_show_sidebar_notify(move |s| {
            let show = s.shows_sidebar();
            if btn_c.is_active() != show {
                btn_c.set_active(show);
            }
        });
    }
    if let Ok(cond) = adw::BreakpointCondition::parse("max-width: 720px") {
        let bp = adw::Breakpoint::new(cond);
        bp.add_setter(&split, "collapsed", Some(&true.to_value()));
        bp.add_setter(&split, "show-sidebar", Some(&false.to_value()));
        window.add_breakpoint(bp);
    }

    let toast_label = gtk::Label::new(None);
    toast_label.add_css_class("copy-toast");
    let toast_revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideUp)
        .transition_duration(180)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .margin_bottom(48)
        .build();
    toast_revealer.set_child(Some(&toast_label));
    toast_revealer.set_can_target(false);
    let content_overlay = gtk::Overlay::new();
    content_overlay.set_hexpand(true);
    content_overlay.set_vexpand(true);
    content_overlay.set_child(Some(&split));
    content_overlay.add_overlay(&toast_revealer);

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 0);
    vbox.append(&header);
    vbox.append(&toolbar);
    vbox.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    vbox.append(&content_overlay);
    vbox.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    vbox.append(&status);
    window.set_content(Some(&vbox));

    let ui = Ui {
        store: store.clone(),
        selection: selection.clone(),
        status: status.clone(),
        path_entry: path_entry.clone(),
        path_label: path_label.clone(),
        back: btn_back.clone(),
        fwd: btn_fwd.clone(),
        stack: stack.clone(),
        list_scroll: list_scroll.clone(),
        grid_scroll: grid_scroll.clone(),
        list_view: list_view.clone(),
        grid_view: grid_view.clone(),
        btn_view: btn_view.clone(),
        toast: CopyToast {
            revealer: toast_revealer.clone(),
            label: toast_label.clone(),
            generation: Rc::new(Cell::new(0)),
        },
    };

    let refresh_holder: Rc<RefCell<Option<std::rc::Weak<dyn Fn()>>>> =
        Rc::new(RefCell::new(None));

    let bg_pending = Rc::new(Cell::new(false));
    let bg_refresh: Rc<dyn Fn()> = {
        let st = state.clone();
        let ui_c = ui.clone();
        let win_c = window.clone();
        let pending = bg_pending.clone();
        Rc::new(move || {
            if pending.get() {
                return;
            }
            pending.set(true);
            let st2 = st.clone();
            let ui2 = ui_c.clone();
            let win2 = win_c.clone();
            let pending2 = pending.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(350), move || {
                pending2.set(false);
                refresh_dir(&st2, &ui2, &win2, false);
                glib::ControlFlow::Break
            });
        })
    };

    let refresh: Rc<dyn Fn()> = {
        let st = state.clone();
        let ui = ui.clone();
        let win = window.clone();
        let holder = refresh_holder.clone();
        let bg = bg_refresh.clone();
        Rc::new(move || {
            refresh_dir(&st, &ui, &win, true);
            if let Some(w) = holder.borrow().as_ref().and_then(|w| w.upgrade()) {
                ensure_monitor(&st, &w, &bg);
            }
        })
    };
    *refresh_holder.borrow_mut() = Some(Rc::downgrade(&refresh));

    let save_cfg: Rc<dyn Fn()> = {
        let st = state.clone();
        let split = split.clone();
        let win = window.clone();
        Rc::new(move || save_config(&st, &split, &win))
    };

    populate_sidebar(&sidebar, &state, &refresh, &window);
    add_actions(&window, &state, &refresh, &sidebar, &save_cfg, &ui, &thumbs);

    attach_drop_target(&list_view, &state, &refresh, &window);
    attach_drop_target(&grid_view, &state, &refresh, &window);
    attach_sidebar_drop_target(&sidebar_sw, &sidebar, &state, &refresh, &window);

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
            if let Some(p) = st.borrow().current.parent() {
                navigate_to(&st, p);
                r();
            }
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        btn_home.connect_clicked(move |_| {
            navigate_to(&st, gio::File::for_path(home_dir()));
            r();
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let win = window.clone();
        let stack_c = path_stack.clone();
        path_entry.connect_activate(move |e| {
            let text = e.text().to_string();
            let file = location_from_text(&text);
            if let Some(p) = file.path() {
                if p.is_dir() {
                    navigate_to(&st, file);
                    stack_c.set_visible_child_name("label");
                    r();
                } else {
                    show_error(&win, &format!("No existe: {}", p.display()));
                }
            } else {
                let st2 = st.clone();
                let r2 = r.clone();
                let stack_c2 = stack_c.clone();
                open_location(file, &win, move |f| {
                    navigate_to(&st2, f);
                    stack_c2.set_visible_child_name("label");
                    r2();
                });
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
        let ui_c = ui.clone();
        let save = save_cfg.clone();
        btn_view.connect_clicked(move |_| {
            toggle_view(&st, &ui_c, &save);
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
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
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
        gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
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
        let save = save_cfg.clone();
        let path_entry_c = path_entry.clone();
        let path_stack_c = path_stack.clone();
        let search_c = search.clone();
        let toast = ui.toast.clone();
        let key = gtk::EventControllerKey::new();
        key.connect_key_pressed(move |_, keyval, _, mods| {
            use gdk::Key;
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let alt = mods.contains(gdk::ModifierType::ALT_MASK);
            if keyval == Key::space
                && !ctrl
                && !alt
                && !path_entry_c.has_focus()
                && !search_c.has_focus()
            {
                preview_selection(&win, &sel, &st);
                return glib::Propagation::Stop;
            }
            if keyval == Key::Delete || keyval == Key::KP_Delete {
                trash_selection(&win, &sel, &r);
                return glib::Propagation::Stop;
            }
            if keyval == Key::F5 {
                r();
                return glib::Propagation::Stop;
            }
            if keyval == Key::F2 && !ctrl {
                rename_selection(&win, &sel, &r);
                return glib::Propagation::Stop;
            }
            if ctrl {
                match keyval {
                    Key::l | Key::L => {
                        path_stack_c.set_visible_child_name("entry");
                        path_entry_c.grab_focus();
                        path_entry_c.select_region(0, -1);
                        return glib::Propagation::Stop;
                    }
                    Key::f | Key::F => {
                        search_c.grab_focus();
                        return glib::Propagation::Stop;
                    }
                    Key::h | Key::H => {
                        toggle_hidden(&st, &r, &save);
                        return glib::Propagation::Stop;
                    }
                    Key::a | Key::A => {
                        sel.select_all();
                        return glib::Propagation::Stop;
                    }
                    Key::c | Key::C => {
                        let n = set_clipboard_from_selection(&sel, &st, false);
                        if n > 0 {
                            toast.show(false, n);
                        }
                        return glib::Propagation::Stop;
                    }
                    Key::x | Key::X => {
                        let n = set_clipboard_from_selection(&sel, &st, true);
                        if n > 0 {
                            toast.show(true, n);
                        }
                        return glib::Propagation::Stop;
                    }
                    Key::v | Key::V => {
                        start_paste(&st, &win, &r);
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            if alt {
                match keyval {
                    Key::Left => {
                        navigate_rel(&st, -1);
                        r();
                        return glib::Propagation::Stop;
                    }
                    Key::Right => {
                        navigate_rel(&st, 1);
                        r();
                        return glib::Propagation::Stop;
                    }
                    Key::Up => {
                        if let Some(p) = st.borrow().current.parent() {
                            navigate_to(&st, p);
                            r();
                        }
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            if keyval == Key::Escape {
                if path_stack_c
                    .visible_child_name()
                    .map(|n| n.as_str() == "entry")
                    .unwrap_or(false)
                {
                    path_stack_c.set_visible_child_name("label");
                } else if !search_c.text().is_empty() {
                    search_c.set_text("");
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key);
    }
    {
        let save = save_cfg.clone();
        window.connect_close_request(move |_| {
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let sb = sidebar.clone();
        let win = window.clone();
        let mon = state.borrow().volume_monitor.clone();
        mon.connect_mount_added(move |_, _| {
            populate_sidebar(&sb, &st, &r, &win);
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let sb = sidebar.clone();
        let win = window.clone();
        let mon = state.borrow().volume_monitor.clone();
        mon.connect_mount_removed(move |_, m| {
            let cur_file = st.borrow().current.clone();
            let left_current = if let Some(uri) = mount_network_uri(m) {
                let base = network_uri_key(&uri);
                let cur_uri = cur_file
                    .path()
                    .and_then(|p| gvfs_uri(&p.display().to_string()))
                    .unwrap_or_else(|| cur_file.uri().to_string());
                let cur = network_uri_key(&cur_uri);
                cur == base || cur.starts_with(&format!("{base}/"))
            } else if let Some(root) = m.root().path() {
                cur_file
                    .path()
                    .map(|p| p == root || p.starts_with(&root))
                    .unwrap_or(false)
            } else {
                false
            };
            if left_current {
                navigate_to(&st, gio::File::for_path(home_dir()));
                r();
            }
            populate_sidebar(&sb, &st, &r, &win);
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let sb = sidebar.clone();
        let win = window.clone();
        let mon = state.borrow().volume_monitor.clone();
        mon.connect_mount_changed(move |_, _| {
            populate_sidebar(&sb, &st, &r, &win);
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let sb = sidebar.clone();
        let win = window.clone();
        let mon = state.borrow().volume_monitor.clone();
        mon.connect_volume_added(move |_, _| {
            populate_sidebar(&sb, &st, &r, &win);
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let sb = sidebar.clone();
        let win = window.clone();
        let mon = state.borrow().volume_monitor.clone();
        mon.connect_volume_removed(move |_, _| {
            populate_sidebar(&sb, &st, &r, &win);
        });
    }
    {
        let st = state.clone();
        let r = refresh.clone();
        let sb = sidebar.clone();
        let win = window.clone();
        let mon = state.borrow().volume_monitor.clone();
        mon.connect_volume_changed(move |_, _| {
            populate_sidebar(&sb, &st, &r, &win);
        });
    }

    refresh();
    window.present();
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DirSig {
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

fn dir_sig(file: &gio::File) -> Option<DirSig> {
    use std::os::unix::fs::MetadataExt;
    let p = file.path()?;
    if p.to_string_lossy().contains("/gvfs/") {
        return None;
    }
    let m = std::fs::metadata(&p).ok()?;
    Some(DirSig {
        mtime: m.mtime(),
        mtime_nsec: m.mtime_nsec(),
        ctime: m.ctime(),
        ctime_nsec: m.ctime_nsec(),
    })
}

fn ensure_monitor(
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
    bg_refresh: &Rc<dyn Fn()>,
) {
    let current = state.borrow().current.clone();
    let uri = current.uri().to_string();
    if matches!(&state.borrow().monitor, Some((u, _)) if u == &uri) {
        return;
    }
    let monitor = current
        .monitor_directory(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>)
        .ok();
    let sig_cell = Rc::new(Cell::new(dir_sig(&current)));
    let mut s = state.borrow_mut();
    s.monitor = monitor.map(|m| {
        let weak = Rc::downgrade(refresh);
        let bg = bg_refresh.clone();
        let cur = current.clone();
        m.connect_changed(move |_, _, _, event| {
            if weak.upgrade().is_none() {
                return;
            }
            use gio::FileMonitorEvent as Ev;
            let structural = matches!(
                event,
                Ev::Created | Ev::Deleted | Ev::Moved | Ev::Renamed | Ev::MovedIn | Ev::MovedOut
            );
            let new_sig = dir_sig(&cur);
            let sig_changed = match (sig_cell.get(), new_sig) {
                (Some(a), Some(b)) => a != b,
                _ => true,
            };
            sig_cell.set(new_sig);
            if structural || sig_changed {
                bg();
            }
        });
        (uri, m)
    });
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
            let file = gio::File::for_uri(&fi.uri());
            if fi.is_dir() {
                let st = state.clone();
                let r = refresh.clone();
                open_location(file, win, move |f| {
                    navigate_to(&st, f);
                    r();
                });
            } else if let Err(e) = ops::open_file(&file) {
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

fn location_from_text(text: &str) -> gio::File {
    let t = text.trim();
    if let Some(unc) = t.strip_prefix("\\\\") {
        let rest = unc.replace('\\', "/");
        if let Ok(uri) = build_network_uri("smb", &rest, "", "") {
            return gio::File::for_uri(&uri);
        }
    }
    if let Some(uri) = normalize_network_uri(t) {
        return gio::File::for_uri(&uri);
    }
    if t.contains("://") {
        gio::File::for_uri(t)
    } else {
        gio::File::for_path(PathBuf::from(shellexpand(t)))
    }
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_percent(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct GvfsRemote {
    scheme: &'static str,
    user: String,
    host: String,
    share: String,
    path: String,
}

fn parse_gvfs_location(path: &str) -> Option<GvfsRemote> {
    let (before, after) = path.split_once("/gvfs/")?;
    if !before.starts_with("/run/user/") {
        return None;
    }
    let (mount, rest) = match after.split_once('/') {
        Some((m, r)) => (m, r.trim_start_matches('/').to_string()),
        None => (after, String::new()),
    };
    let (scheme, params) = if let Some(p) = mount.strip_prefix("smb-share:") {
        ("smb", p)
    } else if let Some(p) = mount.strip_prefix("ftp:") {
        ("ftp", p)
    } else if let Some(p) = mount.strip_prefix("sftp:") {
        ("sftp", p)
    } else {
        return None;
    };
    let mut server = String::new();
    let mut share = String::new();
    let mut user = String::new();
    let mut port = String::new();
    for kv in params.split(',') {
        if let Some((k, v)) = kv.split_once('=') {
            let value = decode_percent(v);
            match k {
                "server" | "host" => server = value,
                "share" => share = value,
                "user" => user = value,
                "port" => port = value,
                _ => {}
            }
        }
    }
    if server.is_empty() {
        return None;
    }
    let mut host = server;
    if scheme != "smb" && !port.is_empty() {
        if host.contains(':') && !host.starts_with('[') {
            host = format!("[{host}]");
        }
        host = format!("{host}:{port}");
    }
    Some(GvfsRemote {
        scheme,
        user,
        host,
        share,
        path: decode_percent(&rest),
    })
}

impl GvfsRemote {
    fn encoded_uri(&self) -> String {
        let mut uri = format!("{}://", self.scheme);
        if !self.user.is_empty() {
            uri.push_str(&encode_uri_component(&self.user));
            uri.push('@');
        }
        uri.push_str(&self.host);
        let mut segments: Vec<String> = Vec::new();
        if self.scheme == "smb" && !self.share.is_empty() {
            segments.push(encode_uri_component(&self.share));
        }
        for segment in self.path.split('/').filter(|s| !s.is_empty()) {
            segments.push(encode_uri_component(segment));
        }
        if !segments.is_empty() {
            uri.push('/');
            uri.push_str(&segments.join("/"));
        }
        uri
    }

    fn display_uri(&self) -> String {
        decode_percent(&self.encoded_uri())
    }
}

fn gvfs_uri(path: &str) -> Option<String> {
    parse_gvfs_location(path).map(|r| r.encoded_uri())
}

fn gvfs_display(path: &str) -> Option<String> {
    parse_gvfs_location(path).map(|r| r.display_uri())
}

fn file_display(file: &gio::File) -> String {
    let uri = file.uri().to_string();
    if let Some(p) = file.path() {
        let ps = p.display().to_string();
        if let Some(pretty) = gvfs_display(&ps) {
            return pretty;
        }
        if !uri.starts_with("file://") {
            return if is_network_uri(&uri) {
                decode_percent(&uri)
            } else {
                uri
            };
        }
        return ps;
    }
    if is_network_uri(&uri) {
        decode_percent(&uri)
    } else {
        uri
    }
}

fn pinned_entry_from_path(path: &Path) -> String {
    let ps = path.display().to_string();
    gvfs_uri(&ps).unwrap_or(ps)
}

fn pinned_entry_text(file: &gio::File) -> String {
    if let Some(p) = file.path() {
        return pinned_entry_from_path(&p);
    }
    file.uri().to_string()
}

fn pinned_label(entry: &str) -> String {
    if entry.contains("://") {
        if is_network_uri(entry) {
            return network_label(entry);
        }
        return file_display(&location_from_text(entry));
    }
    Path::new(entry)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| entry.to_string())
}

fn is_directory_file(file: &gio::File) -> bool {
    if let Some(p) = file.path() {
        return p.is_dir();
    }
    file.query_file_type(gio::FileQueryInfoFlags::NONE, None::<&gio::Cancellable>)
        == gio::FileType::Directory
}

fn open_location<F: FnOnce(gio::File) + 'static>(
    file: gio::File,
    win: &adw::ApplicationWindow,
    on_ready: F,
) {
    let uri = file.uri().to_string();
    let scheme = uri.split_once("://").map(|(s, _)| s).unwrap_or("");
    if file.path().is_some() || matches!(scheme, "trash" | "recent" | "network" | "computer") {
        on_ready(file);
        return;
    }
    let ftype = file.query_file_type(
        gio::FileQueryInfoFlags::NONE,
        None::<&gio::Cancellable>,
    );
    if ftype == gio::FileType::Mountable {
        let op = gtk::MountOperation::new(Some(win));
        let win_c = win.clone();
        let file_c = file.clone();
        file.mount_mountable(
            gio::MountMountFlags::NONE,
            Some(&op),
            None::<&gio::Cancellable>,
            move |res| match res {
                Ok(mounted) => on_ready(mounted),
                Err(e) if e.matches(gio::IOErrorEnum::AlreadyMounted) => on_ready(file_c),
                Err(e) => show_error(&win_c, &format!("No se pudo conectar:\n{e}")),
            },
        );
        return;
    }
    if file
        .find_enclosing_mount(None::<&gio::Cancellable>)
        .is_ok()
    {
        on_ready(file);
        return;
    }
    let op = gtk::MountOperation::new(Some(win));
    let win_c = win.clone();
    let file_c = file.clone();
    file.mount_enclosing_volume(
        gio::MountMountFlags::NONE,
        Some(&op),
        None::<&gio::Cancellable>,
        move |res| match res {
            Ok(()) => on_ready(file_c),
            Err(e) if e.matches(gio::IOErrorEnum::AlreadyMounted) => on_ready(file_c),
            Err(e) => show_error(&win_c, &format!("No se pudo conectar:\n{e}")),
        },
    );
}

fn navigate_to(state: &Rc<RefCell<State>>, file: gio::File) {
    let mut s = state.borrow_mut();
    let pos = s.hist_pos;
    s.history.truncate(pos.saturating_add(1));
    s.history.push(file.clone());
    s.hist_pos = s.history.len() - 1;
    s.current = file;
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
    let key = s.sort_key;
    let desc = s.sort_desc;
    v.sort_by(|a, b| {
        if a.item.is_dir() != b.item.is_dir() {
            return b.item.is_dir().cmp(&a.item.is_dir());
        }
        let ord = match key {
            SortKey::Name => a
                .item
                .name()
                .to_lowercase()
                .cmp(&b.item.name().to_lowercase()),
            SortKey::Size => a.item.size_bytes().cmp(&b.item.size_bytes()),
            SortKey::Modified => a.item.modified_ts().cmp(&b.item.modified_ts()),
        };
        if desc {
            ord.reverse()
        } else {
            ord
        }
    });
    v
}

fn refresh_dir(
    state: &Rc<RefCell<State>>,
    ui: &Ui,
    win: &adw::ApplicationWindow,
    show_loading: bool,
) {
    let dir = state.borrow().current.clone();
    let display = file_display(&dir);
    ui.path_entry.set_text(&display);
    ui.path_label.set_text(&display);
    ui.path_entry.set_tooltip_text(Some(&display));
    ui.path_label
        .set_tooltip_text(Some(&format!("{display}\nClic para editar (Ctrl+L)")));
    {
        let s = state.borrow();
        ui.back.set_sensitive(s.hist_pos > 0);
        ui.fwd
            .set_sensitive(s.hist_pos + 1 < s.history.len());
    }
    let cancel = gio::Cancellable::new();
    let gen = {
        let mut s = state.borrow_mut();
        if let Some(old) = s.list_cancel.take() {
            old.cancel();
        }
        s.nav_gen = s.nav_gen.wrapping_add(1);
        s.list_cancel = Some(cancel.clone());
        s.nav_gen
    };
    if show_loading {
        ui.status.set_text(&format!("Cargando {display}…"));
    }
    let st = state.clone();
    let ui_c = ui.clone();
    let win_c = win.clone();
    let dir_c = dir.clone();
    let cancel_cb = cancel.clone();
    ops::list_dir_async(&dir, &cancel, move |res| {
        if cancel_cb.is_cancelled() {
            return;
        }
        if st.borrow().nav_gen != gen {
            return;
        }
        match res {
            Ok(entries) => {
                let selected_uris: HashSet<String> = (0..ui_c.selection.n_items())
                    .filter(|&i| ui_c.selection.is_selected(i))
                    .filter_map(|i| ui_c.selection.item(i))
                    .filter_map(|o| o.downcast::<FileItem>().ok())
                    .map(|fi| fi.uri())
                    .collect();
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
                            &e.file.uri(),
                            &size_text,
                            e.size,
                            &ops::human_time(e.modified),
                            e.modified,
                            &e.perms,
                            e.is_dir,
                            e.hidden,
                            e.is_image,
                            &e.content_type,
                            e.icon,
                        ),
                    });
                }
                st.borrow_mut().store_all = all;
                let vis = {
                    let s = st.borrow();
                    filtered_sorted(&s)
                };
                let scroll = if ui_c.stack.visible_child_name().as_deref() == Some("list") {
                    ui_c.list_scroll.vadjustment()
                } else {
                    ui_c.grid_scroll.vadjustment()
                };
                let saved_scroll = if show_loading { 0.0 } else { scroll.value() };
                ui_c.store.remove_all();
                ui_c.selection.unselect_all();
                let mut sel_indices = Vec::new();
                for (idx, c) in vis.iter().enumerate() {
                    if selected_uris.contains(&c.item.uri()) {
                        sel_indices.push(idx as u32);
                    }
                    ui_c.store.append(&c.item);
                }
                for idx in sel_indices {
                    ui_c.selection.select_item(idx, false);
                }
                scroll.set_value(saved_scroll);
                let ndir = vis.iter().filter(|c| c.item.is_dir()).count();
                ui_c.status.set_text(&format!(
                    "{}  ·  {} carpetas, {} archivos",
                    file_display(&dir_c),
                    ndir,
                    vis.len() - ndir
                ));
            }
            Err(e) => {
                let msg = format!("No se pudo leer {}:\n{e}", file_display(&dir_c));
                ui_c.status
                    .set_text(&format!("Error al leer {}", file_display(&dir_c)));
                show_error(&win_c, &msg);
            }
        }
    });
}

fn selected_items(sel: &gtk::MultiSelection) -> Vec<SelectedItem> {
    let mut out = Vec::new();
    for i in 0..sel.n_items() {
        if sel.is_selected(i) {
            if let Some(o) = sel.item(i) {
                if let Ok(fi) = o.downcast::<FileItem>() {
                    out.push(SelectedItem {
                        file: gio::File::for_uri(&fi.uri()),
                        is_dir: fi.is_dir(),
                        name: fi.name(),
                        content_type: fi.content_type(),
                        icon: fi.icon(),
                    });
                }
            }
        }
    }
    out
}

fn selected_files(sel: &gtk::MultiSelection) -> Vec<gio::File> {
    selected_items(sel).into_iter().map(|i| i.file).collect()
}

fn preview_selection(
    win: &adw::ApplicationWindow,
    sel: &gtk::MultiSelection,
    state: &Rc<RefCell<State>>,
) {
    let items = selected_items(sel);
    if let Some(item) = items.first() {
        let ctrl = state.borrow().preview.clone();
        ctrl.show(
            win,
            preview::Request {
                uri: item.file.uri().to_string(),
                name: item.name.clone(),
                content_type: item.content_type.clone(),
                is_dir: item.is_dir,
                icon: item.icon.clone(),
            },
        );
    }
}

fn set_clipboard_from_selection(
    sel: &gtk::MultiSelection,
    state: &Rc<RefCell<State>>,
    cut: bool,
) -> usize {
    let files = selected_files(sel);
    if files.is_empty() {
        return 0;
    }
    let count = files.len();
    let mut s = state.borrow_mut();
    s.clipboard = files;
    s.clipboard_cut = cut;
    count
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
    win: &adw::ApplicationWindow,
    sel: &gtk::MultiSelection,
    refresh: &Rc<dyn Fn()>,
) {
    let files = selected_files(sel);
    if files.is_empty() {
        return;
    }
    let win_c = win.clone();
    let r = refresh.clone();
    run_bg(
        move || ops::trash_files(&files),
        move |failed| {
            if failed.is_empty() {
                r();
                return;
            }
            let perm: Vec<PathBuf> = failed
                .iter()
                .filter(|(_, m)| ops::is_permission_error(m))
                .filter_map(|(f, _)| f.path())
                .collect();
            if !perm.is_empty() && perm.len() == failed.len() {
                ask_admin(
                    &win_c,
                    "Se necesita permiso de administrador",
                    &format!(
                        "Sin permiso para mover a la papelera:\n{}\n\n¿Borrar definitivamente como administrador?",
                        short_names(&perm)
                    ),
                    "delete",
                    perm,
                );
            } else {
                let retry_files: Vec<gio::File> = failed.iter().map(|(f, _)| f.clone()).collect();
                let detail = failed[0].1.clone();
                confirm_permanent_delete(
                    &win_c,
                    retry_files,
                    &r,
                    &format!(
                        "No se pudo mover a la papelera:\n{detail}\n\n¿Borrar definitivamente sin pasar por la papelera?"
                    ),
                );
            }
            r();
        },
    );
}

fn delete_perm_selection(
    win: &adw::ApplicationWindow,
    sel: &gtk::MultiSelection,
    refresh: &Rc<dyn Fn()>,
) {
    let files = selected_files(sel);
    if files.is_empty() {
        return;
    }
    confirm_permanent_delete(
        win,
        files.clone(),
        refresh,
        &format!(
            "Se borrarán {} elementos. No se puede deshacer.\n¿Continuar?",
            files.len()
        ),
    );
}

fn confirm_permanent_delete(
    win: &adw::ApplicationWindow,
    files: Vec<gio::File>,
    refresh: &Rc<dyn Fn()>,
    message: &str,
) {
    if files.is_empty() {
        return;
    }
    let dlg = gtk::MessageDialog::new(
        Some(win),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Question,
        gtk::ButtonsType::OkCancel,
        message,
    );
    let win_c = win.clone();
    let r = refresh.clone();
    dlg.connect_response(move |d, resp| {
        d.destroy();
        if resp != gtk::ResponseType::Ok {
            return;
        }
        let files_c = files.clone();
        let win2 = win_c.clone();
        let r2 = r.clone();
        run_bg(
            move || ops::delete_files(&files_c),
            move |failed| {
                if failed.is_empty() {
                    r2();
                    return;
                }
                let perm: Vec<PathBuf> = failed
                    .iter()
                    .filter(|(_, m)| ops::is_permission_error(m))
                    .filter_map(|(f, _)| f.path())
                    .collect();
                if !perm.is_empty() && perm.len() == failed.len() {
                    ask_admin(
                        &win2,
                        "Se necesita permiso de administrador",
                        &format!(
                            "Sin permiso para borrar:\n{}\n\n¿Reintentar como administrador?",
                            short_names(&perm)
                        ),
                        "delete",
                        perm,
                    );
                } else {
                    show_error(&win2, &format!("No se pudo borrar:\n{}", failed[0].1));
                }
                r2();
            },
        );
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

fn show_error(win: &impl IsA<gtk::Window>, msg: &str) {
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

fn show_props(win: &adw::ApplicationWindow, file: &gio::File) {
    if let Some(p) = file.path() {
        let body = match std::fs::symlink_metadata(&p) {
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
        show_props_dialog(win, &body);
        return;
    }
    let win_c = win.clone();
    let file_c = file.clone();
    file.query_info_async(
        "standard::name,standard::type,standard::size",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        glib::Priority::DEFAULT,
        None::<&gio::Cancellable>,
        move |res| {
            let body = match res {
                Ok(info) => {
                    let kind = if info.file_type() == gio::FileType::Directory {
                        "carpeta"
                    } else {
                        "archivo"
                    };
                    format!(
                        "Nombre: {}\nTipo: {kind}\nTamaño: {}\nRuta: {}",
                        info.display_name(),
                        ops::human_size(info.size()),
                        file_c.uri()
                    )
                }
                Err(e) => format!("No se pudo leer: {e}"),
            };
            show_props_dialog(&win_c, &body);
        },
    );
}

fn show_props_dialog(win: &adw::ApplicationWindow, body: &str) {
    let dlg = gtk::MessageDialog::new(
        Some(win),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Info,
        gtk::ButtonsType::Close,
        body,
    );
    dlg.set_title(Some("Propiedades"));
    dlg.connect_response(|d, _| d.destroy());
    dlg.show();
}

fn xdg_dir(dir: glib::UserDirectory, fallback: &str) -> Option<PathBuf> {
    if let Some(p) = glib::user_special_dir(dir) {
        if p.is_dir() {
            return Some(p);
        }
        return None;
    }
    let p = home_dir().join(fallback);
    if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

fn add_sidebar_header(sidebar: &Sidebar, text: &str) {
    let header = gtk::ListBoxRow::new();
    header.set_activatable(false);
    header.set_selectable(false);
    let l = gtk::Label::new(Some(text));
    l.set_halign(gtk::Align::Start);
    l.set_margin_start(12);
    l.set_margin_top(10);
    l.set_margin_bottom(4);
    l.add_css_class("dim-label");
    header.set_child(Some(&l));
    sidebar.list.append(&header);
}

fn add_sidebar_row(
    sidebar: &Sidebar,
    icon_name: &str,
    label: &str,
    file: gio::File,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
    win: &adw::ApplicationWindow,
    remove: Option<SidebarRemove>,
) {
    let row = gtk::ListBoxRow::new();
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    b.add_css_class("sidebar-row");
    b.set_margin_start(14);
    b.set_margin_end(14);
    b.set_margin_top(10);
    b.set_margin_bottom(10);
    let icon = gtk::Image::from_icon_name(icon_name);
    icon.set_pixel_size(28);
    b.append(&icon);
    let l = gtk::Label::new(Some(label));
    l.set_halign(gtk::Align::Start);
    l.set_hexpand(true);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_tooltip_text(Some(label));
    l.add_css_class("sidebar-label");
    b.append(&l);
    row.set_child(Some(&b));
    let st = state.clone();
    let r = refresh.clone();
    let win_c = win.clone();
    let file_click = file.clone();
    let sb_click = sidebar.clone();
    let gesture = gtk::GestureClick::builder().button(1).build();
    gesture.connect_released(move |_, _, _, _| {
        let st2 = st.clone();
        let r2 = r.clone();
        let sb2 = sb_click.clone();
        open_location(file_click.clone(), &win_c, move |f| {
            navigate_to(&st2, f);
            if sb2.split.is_collapsed() {
                sb2.split.set_show_sidebar(false);
            }
            r2();
        });
    });
    row.add_controller(gesture);
    if let Some(remove) = remove {
        let sb = sidebar.clone();
        let st = state.clone();
        let r = refresh.clone();
        let win_c = win.clone();
        let label_c = label.to_string();
        let remove_c = remove.clone();
        let file_c = file.clone();
        let remove_txt = match &remove {
            SidebarRemove::Network(_) => "Quitar de Red",
            SidebarRemove::Pinned(_) => "Quitar de anclados",
        };
        let pop_gesture = gtk::GestureClick::builder().button(3).build();
        pop_gesture.connect_pressed(move |g, _, x, y| {
            let Some(w) = g.widget() else {
                return;
            };
            let pop = gtk::Popover::new();
            pop.set_parent(&w);
            pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            let vb = gtk::Box::new(gtk::Orientation::Vertical, 0);
            vb.set_margin_start(4);
            vb.set_margin_end(4);
            vb.set_margin_top(4);
            vb.set_margin_bottom(4);
            let open_b = gtk::Button::with_label("Abrir");
            {
                let pop_c = pop.clone();
                let file_o = file_c.clone();
                let st_o = st.clone();
                let r_o = r.clone();
                let win_o = win_c.clone();
                let sb_o = sb.clone();
                open_b.connect_clicked(move |_| {
                    pop_c.popdown();
                    let st2 = st_o.clone();
                    let r2 = r_o.clone();
                    let sb2 = sb_o.clone();
                    open_location(file_o.clone(), &win_o, move |f| {
                        navigate_to(&st2, f);
                        if sb2.split.is_collapsed() {
                            sb2.split.set_show_sidebar(false);
                        }
                        r2();
                    });
                });
            }
            vb.append(&open_b);
            let lbl = gtk::Label::new(Some(&label_c));
            lbl.set_margin_top(4);
            lbl.set_margin_bottom(4);
            lbl.add_css_class("dim-label");
            vb.append(&lbl);
            let remove_b = gtk::Button::with_label(remove_txt);
            {
                let pop_c = pop.clone();
                let remove_c2 = remove_c.clone();
                let sb_c = sb.clone();
                let st_r = st.clone();
                let r_r = r.clone();
                let win_r = win_c.clone();
                remove_b.connect_clicked(move |_| {
                    pop_c.popdown();
                    match &remove_c2 {
                        SidebarRemove::Network(uri) => {
                            remove_network_location(&st_r, uri, &sb_c, &r_r, &win_r);
                        }
                        SidebarRemove::Pinned(entry) => {
                            remove_pinned_location(&st_r, entry, &sb_c, &r_r, &win_r);
                        }
                    }
                });
            }
            vb.append(&remove_b);
            pop.set_child(Some(&vb));
            pop.popup();
        });
        row.add_controller(pop_gesture);
    }
    sidebar.list.append(&row);
}

fn add_device_row(
    sidebar: &Sidebar,
    dev: &RemovableDevice,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
    win: &adw::ApplicationWindow,
) {
    let row = gtk::ListBoxRow::new();
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    b.add_css_class("sidebar-row");
    b.set_margin_start(14);
    b.set_margin_end(14);
    b.set_margin_top(10);
    b.set_margin_bottom(10);
    let icon = gtk::Image::from_gicon(&dev.icon);
    icon.set_pixel_size(28);
    b.append(&icon);
    let l = gtk::Label::new(Some(&dev.label));
    l.set_halign(gtk::Align::Start);
    l.set_hexpand(true);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_tooltip_text(Some(&dev.label));
    l.add_css_class("sidebar-label");
    b.append(&l);
    row.set_child(Some(&b));

    {
        let dev_click = dev.clone();
        let st = state.clone();
        let r = refresh.clone();
        let win_c = win.clone();
        let sb = sidebar.clone();
        let gesture = gtk::GestureClick::builder().button(1).build();
        gesture.connect_released(move |_, _, _, _| {
            let st2 = st.clone();
            let r2 = r.clone();
            let sb2 = sb.clone();
            open_device(&dev_click, &win_c, move |f| {
                navigate_to(&st2, f);
                if sb2.split.is_collapsed() {
                    sb2.split.set_show_sidebar(false);
                }
                r2();
            });
        });
        row.add_controller(gesture);
    }

    if dev.mount.is_some() {
        let dev_ctx = dev.clone();
        let sb = sidebar.clone();
        let st = state.clone();
        let r = refresh.clone();
        let win_c = win.clone();
        let pop_gesture = gtk::GestureClick::builder().button(3).build();
        pop_gesture.connect_pressed(move |g, _, x, y| {
            let Some(w) = g.widget() else {
                return;
            };
            let pop = gtk::Popover::new();
            pop.set_parent(&w);
            pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            let vb = gtk::Box::new(gtk::Orientation::Vertical, 0);
            vb.set_margin_start(4);
            vb.set_margin_end(4);
            vb.set_margin_top(4);
            vb.set_margin_bottom(4);
            let open_b = gtk::Button::with_label("Abrir");
            {
                let pop_c = pop.clone();
                let dev_o = dev_ctx.clone();
                let st_o = st.clone();
                let r_o = r.clone();
                let win_o = win_c.clone();
                let sb_o = sb.clone();
                open_b.connect_clicked(move |_| {
                    pop_c.popdown();
                    let st2 = st_o.clone();
                    let r2 = r_o.clone();
                    let sb2 = sb_o.clone();
                    open_device(&dev_o, &win_o, move |f| {
                        navigate_to(&st2, f);
                        if sb2.split.is_collapsed() {
                            sb2.split.set_show_sidebar(false);
                        }
                        r2();
                    });
                });
            }
            vb.append(&open_b);
            let lbl = gtk::Label::new(Some(&dev_ctx.label));
            lbl.set_margin_top(4);
            lbl.set_margin_bottom(4);
            lbl.add_css_class("dim-label");
            vb.append(&lbl);
            let unmount_b = gtk::Button::with_label("Desmontar");
            {
                let pop_c = pop.clone();
                let dev_u = dev_ctx.clone();
                let sb_c = sb.clone();
                let st_u = st.clone();
                let r_u = r.clone();
                let win_u = win_c.clone();
                unmount_b.connect_clicked(move |_| {
                    pop_c.popdown();
                    unmount_device(&dev_u, &win_u, &sb_c, &st_u, &r_u);
                });
            }
            vb.append(&unmount_b);
            pop.set_child(Some(&vb));
            pop.popup();
        });
        row.add_controller(pop_gesture);
    }

    sidebar.list.append(&row);
}

fn populate_sidebar(
    sidebar: &Sidebar,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
    win: &adw::ApplicationWindow,
) {
    while let Some(child) = sidebar.list.first_child() {
        sidebar.list.remove(&child);
    }
    let home = home_dir();
    add_sidebar_row(
        sidebar,
        "go-home-symbolic",
        "Inicio",
        gio::File::for_path(home.clone()),
        state,
        refresh,
        win,
        None,
    );
    if let Some(p) = xdg_dir(glib::UserDirectory::Documents, "Documentos") {
        add_sidebar_row(
            sidebar,
            "folder-documents-symbolic",
            "Documentos",
            gio::File::for_path(p),
            state,
            refresh,
            win,
            None,
        );
    }
    if let Some(p) = xdg_dir(glib::UserDirectory::Downloads, "Descargas") {
        add_sidebar_row(
            sidebar,
            "folder-download-symbolic",
            "Descargas",
            gio::File::for_path(p),
            state,
            refresh,
            win,
            None,
        );
    }
    add_sidebar_row(
        sidebar,
        "user-trash-symbolic",
        "Papelera",
        gio::File::for_uri("trash:///"),
        state,
        refresh,
        win,
        None,
    );

    let pinned = state.borrow().pinned.clone();
    if !pinned.is_empty() {
        add_sidebar_header(sidebar, "Anclados");
        for entry in pinned {
            let label = pinned_label(&entry);
            let file = location_from_text(&entry);
            add_sidebar_row(
                sidebar,
                "folder-symbolic",
                &label,
                file,
                state,
                refresh,
                win,
                Some(SidebarRemove::Pinned(entry)),
            );
        }
    }

    let devices = removable_devices();
    if !devices.is_empty() {
        add_sidebar_header(sidebar, "Dispositivos");
        for dev in &devices {
            add_device_row(sidebar, dev, state, refresh, win);
        }
    }

    let network = current_network_uris(state);
    if !network.is_empty() {
        add_sidebar_header(sidebar, "Red");
        for uri in network {
            add_sidebar_row(
                sidebar,
                "network-workgroup-symbolic",
                &network_label(&uri),
                gio::File::for_uri(&uri),
                state,
                refresh,
                win,
                Some(SidebarRemove::Network(uri)),
            );
        }
    }
}

fn remove_network_location(
    state: &Rc<RefCell<State>>,
    uri: &str,
    sidebar: &Sidebar,
    refresh: &Rc<dyn Fn()>,
    win: &adw::ApplicationWindow,
) {
    {
        let mut s = state.borrow_mut();
        s.network.retain(|u| u != uri);
        save_network_locations(&s.network);
    }
    let base = network_uri_key(uri);
    let cur_file = state.borrow().current.clone();
    let cur_uri = cur_file
        .path()
        .and_then(|p| gvfs_uri(&p.display().to_string()))
        .unwrap_or_else(|| cur_file.uri().to_string());
    let cur = network_uri_key(&cur_uri);
    if cur == base || cur.starts_with(&format!("{base}/")) {
        navigate_to(state, gio::File::for_path(home_dir()));
        refresh();
    }
    match find_mount_for_uri(uri) {
        Some(m) => {
            let op = gtk::MountOperation::new(Some(win));
            let sb = sidebar.clone();
            let st = state.clone();
            let r = refresh.clone();
            let win_c = win.clone();
            let uri_c = uri.to_string();
            m.unmount_with_operation(
                gio::MountUnmountFlags::NONE,
                Some(&op),
                None::<&gio::Cancellable>,
                move |res| {
                    if let Err(e) = res {
                        show_error(&win_c, &format!("No se pudo desconectar {uri_c}:\n{e}"));
                    }
                    populate_sidebar(&sb, &st, &r, &win_c);
                    r();
                },
            );
        }
        None => {
            populate_sidebar(sidebar, state, refresh, win);
            refresh();
        }
    }
}

fn remove_pinned_location(
    state: &Rc<RefCell<State>>,
    entry: &str,
    sidebar: &Sidebar,
    refresh: &Rc<dyn Fn()>,
    win: &adw::ApplicationWindow,
) {
    {
        let mut s = state.borrow_mut();
        s.pinned.retain(|e| e != entry);
        save_pinned_locations(&s.pinned);
    }
    populate_sidebar(sidebar, state, refresh, win);
}

fn attach_sidebar_drop_target(
    widget: &impl IsA<gtk::Widget>,
    sidebar: &Sidebar,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
    win: &adw::ApplicationWindow,
) {
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    let sb = sidebar.clone();
    let st = state.clone();
    let r = refresh.clone();
    let w = win.clone();
    drop.connect_drop(move |_, value, _, _| {
        let Some(list) = value.get::<gdk::FileList>().ok() else {
            return false;
        };
        let mut handled = false;
        let mut added = false;
        {
            let mut s = st.borrow_mut();
            for file in list.files() {
                if !is_directory_file(&file) {
                    continue;
                }
                handled = true;
                let entry = pinned_entry_text(&file);
                if entry.is_empty() || s.pinned.iter().any(|e| e == &entry) {
                    continue;
                }
                s.pinned.push(entry);
                added = true;
            }
            if added {
                save_pinned_locations(&s.pinned);
            }
        }
        if added {
            populate_sidebar(&sb, &st, &r, &w);
        }
        handled
    });
    widget.add_controller(drop);
}

fn attach_drop_target(
    widget: &impl IsA<gtk::Widget>,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
    win: &adw::ApplicationWindow,
) {
    let drop = gtk::DropTarget::new(
        gdk::FileList::static_type(),
        gdk::DragAction::COPY | gdk::DragAction::MOVE,
    );
    let st = state.clone();
    let r = refresh.clone();
    let w = win.clone();
    drop.connect_drop(move |_, value, _, _| {
        let Some(list) = value.get::<gdk::FileList>().ok() else {
            return false;
        };
        let files = list.files();
        if files.is_empty() {
            return false;
        }
        let dest = st.borrow().current.clone();
        start_transfer(files, dest, false, &w, &st, &r);
        true
    });
    widget.add_controller(drop);
}

fn toggle_hidden(state: &Rc<RefCell<State>>, refresh: &Rc<dyn Fn()>, save: &Rc<dyn Fn()>) -> bool {
    let next = {
        let mut s = state.borrow_mut();
        let n = !s.show_hidden;
        s.show_hidden = n;
        n
    };
    refresh();
    save();
    next
}

fn prompt_connect_network(
    win: &adw::ApplicationWindow,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
    sidebar: &Sidebar,
) {
    let dlg = gtk::Dialog::with_buttons(
        Some("Conectar a servidor"),
        Some(win),
        gtk::DialogFlags::MODAL,
        &[
            ("Cancelar", gtk::ResponseType::Cancel),
            ("Conectar", gtk::ResponseType::Accept),
        ],
    );
    let content = dlg.content_area();
    let grid = gtk::Grid::builder()
        .row_spacing(8)
        .column_spacing(8)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();

    let proto = gtk::ComboBoxText::new();
    proto.append_text("SMB / CIFS");
    proto.append_text("FTP");
    proto.append_text("SFTP");
    proto.set_active(Some(0));

    let host = gtk::Entry::new();
    host.set_placeholder_text(Some("servidor (ej. 192.168.1.10 o nas.local)"));
    host.set_hexpand(true);

    let share = gtk::Entry::new();
    share.set_placeholder_text(Some("recurso o carpeta (ej. public)"));
    share.set_hexpand(true);

    let user = gtk::Entry::new();
    user.set_placeholder_text(Some("usuario (opcional)"));
    user.set_hexpand(true);

    grid.attach(&gtk::Label::new(Some("Protocolo")), 0, 0, 1, 1);
    grid.attach(&proto, 1, 0, 1, 1);
    grid.attach(&gtk::Label::new(Some("Servidor")), 0, 1, 1, 1);
    grid.attach(&host, 1, 1, 1, 1);
    grid.attach(&gtk::Label::new(Some("Recurso")), 0, 2, 1, 1);
    grid.attach(&share, 1, 2, 1, 1);
    grid.attach(&gtk::Label::new(Some("Usuario")), 0, 3, 1, 1);
    grid.attach(&user, 1, 3, 1, 1);
    grid.set_hexpand(true);
    content.append(&grid);

    host.connect_activate({
        let dlg = dlg.clone();
        move |_| dlg.response(gtk::ResponseType::Accept)
    });

    let st = state.clone();
    let win_c = win.clone();
    let r = refresh.clone();
    let sidebar_c = sidebar.clone();
    let host_c = host.clone();
    let share_c = share.clone();
    let user_c = user.clone();
    let proto_c = proto.clone();

    dlg.connect_response(move |d, resp| {
        if resp != gtk::ResponseType::Accept {
            d.destroy();
            return;
        }
        let scheme = match proto_c.active().unwrap_or(0) {
            0 => "smb",
            1 => "ftp",
            _ => "sftp",
        };
        let host_txt = host_c.text().trim().to_string();
        let user_txt = user_c.text().trim().to_string();
        let share_txt = share_c.text().trim().trim_matches('/').to_string();
        let uri = match build_network_uri(scheme, &host_txt, &share_txt, &user_txt) {
            Ok(uri) => uri,
            Err(e) => {
                show_error(&win_c, &e);
                return;
            }
        };
        d.destroy();

        let file = gio::File::for_uri(&uri);
        let st2 = st.clone();
        let r2 = r.clone();
        let win2 = win_c.clone();
        let sidebar2 = sidebar_c.clone();
        open_location(file, &win_c, move |f| {
            {
                let mut s = st2.borrow_mut();
                if !s.network.iter().any(|u| u == &uri) {
                    s.network.push(uri.clone());
                }
                save_network_locations(&s.network);
            }
            populate_sidebar(&sidebar2, &st2, &r2, &win2);
            navigate_to(&st2, f);
            r2();
        });
    });
    dlg.show();
}

fn list_factory(
    selection: gtk::MultiSelection,
    icon_size: i32,
    thumbs: ThumbCache,
) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(move |_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.set_margin_start(8);
        row.set_margin_end(8);
        row.set_margin_top(4);
        row.set_margin_bottom(4);
        let icon = gtk::Image::new();
        icon.set_pixel_size(icon_size);
        let name = gtk::Label::new(None);
        name.set_halign(gtk::Align::Start);
        name.set_hexpand(true);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.add_css_class("list-caption");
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

        let item_c = item.clone();
        let sel_c = selection.clone();
        let drag = gtk::DragSource::builder()
            .actions(gdk::DragAction::COPY | gdk::DragAction::MOVE)
            .build();
        drag.connect_prepare(move |_, _, _| {
            let fi = item_c.item().and_downcast::<FileItem>()?;
            let files = if sel_c.is_selected(item_c.position()) {
                let v = selected_files(&sel_c);
                if v.is_empty() {
                    vec![gio::File::for_uri(&fi.uri())]
                } else {
                    v
                }
            } else {
                vec![gio::File::for_uri(&fi.uri())]
            };
            let list = gdk::FileList::from_array(&files);
            Some(gdk::ContentProvider::for_value(&list.to_value()))
        });
        row.add_controller(drag);

        item.set_child(Some(&row));
    });
    let thumbs_bind = thumbs.clone();
    let bind_size = icon_size;
    f.connect_bind(move |_, obj| {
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
        thumbs_bind.bind(&icon, &fi, bind_size);
    });
    f
}

fn grid_factory(
    selection: gtk::MultiSelection,
    icon_size: i32,
    thumbs: ThumbCache,
) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(move |_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        b.set_margin_start(8);
        b.set_margin_end(8);
        b.set_margin_top(8);
        b.set_margin_bottom(8);
        let icon = gtk::Image::new();
        icon.set_pixel_size(icon_size);
        let name = gtk::Label::new(None);
        name.set_wrap(true);
        name.set_max_width_chars(14);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        name.set_justify(gtk::Justification::Center);
        name.add_css_class("grid-caption");
        b.append(&icon);
        b.append(&name);

        let item_c = item.clone();
        let sel_c = selection.clone();
        let drag = gtk::DragSource::builder()
            .actions(gdk::DragAction::COPY | gdk::DragAction::MOVE)
            .build();
        drag.connect_prepare(move |_, _, _| {
            let fi = item_c.item().and_downcast::<FileItem>()?;
            let files = if sel_c.is_selected(item_c.position()) {
                let v = selected_files(&sel_c);
                if v.is_empty() {
                    vec![gio::File::for_uri(&fi.uri())]
                } else {
                    v
                }
            } else {
                vec![gio::File::for_uri(&fi.uri())]
            };
            let list = gdk::FileList::from_array(&files);
            Some(gdk::ContentProvider::for_value(&list.to_value()))
        });
        b.add_controller(drag);

        item.set_child(Some(&b));
    });
    let thumbs_bind = thumbs.clone();
    let bind_size = icon_size;
    f.connect_bind(move |_, obj| {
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
        thumbs_bind.bind(&icon, &fi, bind_size);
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
    let items = selected_items(sel);
    let pop = gtk::Popover::new();
    pop.set_parent(parent);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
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

    if items.len() == 1 {
        let st = state.clone();
        let win_c = win.clone();
        let r = refresh.clone();
        let it = items[0].clone();
        add_btn(
            "Abrir",
            Box::new(move || {
                if it.is_dir {
                    let st2 = st.clone();
                    let r2 = r.clone();
                    open_location(it.file.clone(), &win_c, move |file| {
                        navigate_to(&st2, file);
                        r2();
                    });
                } else if let Err(e) = ops::open_file(&it.file) {
                    show_error(&win_c, &format!("No se pudo abrir:\n{e:#}"));
                }
            }),
        );
        let win_c = win.clone();
        let st = state.clone();
        let sel_c = sel.clone();
        add_btn(
            "Vista previa",
            Box::new(move || preview_selection(&win_c, &sel_c, &st)),
        );
        let win_c = win.clone();
        let r = refresh.clone();
        let it = items[0].clone();
        add_btn(
            "Renombrar…",
            Box::new(move || prompt_rename(&win_c, &it.file, &r)),
        );
    }
    if !items.is_empty() {
        let st = state.clone();
        let sel_c = sel.clone();
        add_btn(
            "Copiar",
            Box::new(move || {
                set_clipboard_from_selection(&sel_c, &st, false);
            }),
        );
        let st = state.clone();
        let sel_c = sel.clone();
        add_btn(
            "Cortar",
            Box::new(move || {
                set_clipboard_from_selection(&sel_c, &st, true);
            }),
        );
        let win_c = win.clone();
        let sel_c = sel.clone();
        let r = refresh.clone();
        add_btn(
            "Mover a la papelera",
            Box::new(move || trash_selection(&win_c, &sel_c, &r)),
        );
        let win_c = win.clone();
        let sel_c = sel.clone();
        let r = refresh.clone();
        add_btn(
            "Borrar definitivamente…",
            Box::new(move || delete_perm_selection(&win_c, &sel_c, &r)),
        );
        let win_c = win.clone();
        let f = items[0].file.clone();
        add_btn(
            "Propiedades",
            Box::new(move || show_props(&win_c, &f)),
        );
    } else {
        let st = state.clone();
        let win_c = win.clone();
        let r = refresh.clone();
        add_btn(
            "Pegar",
            Box::new(move || start_paste(&st, &win_c, &r)),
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

fn start_paste(state: &Rc<RefCell<State>>, win: &adw::ApplicationWindow, refresh: &Rc<dyn Fn()>) {
    let (clip, cut, dest) = {
        let s = state.borrow();
        (s.clipboard.clone(), s.clipboard_cut, s.current.clone())
    };
    if clip.is_empty() {
        return;
    }
    start_transfer(clip, dest, cut, win, state, refresh);
}

fn prompt_conflict(
    win: &adw::ApplicationWindow,
    count: usize,
    cb: impl FnOnce(ops::ConflictPolicy) + 'static,
) {
    let dlg = gtk::Dialog::with_buttons(
        Some("Archivos existentes"),
        Some(win),
        gtk::DialogFlags::MODAL,
        &[
            ("Cancelar", gtk::ResponseType::Cancel),
            ("Omitir existentes", gtk::ResponseType::No),
            ("Renombrar", gtk::ResponseType::Apply),
            ("Reemplazar", gtk::ResponseType::Yes),
        ],
    );
    let lbl = gtk::Label::new(Some(&format!(
        "Hay {count} elementos que ya existen en el destino.\n¿Qué quieres hacer?"
    )));
    lbl.set_margin_start(16);
    lbl.set_margin_end(16);
    lbl.set_margin_top(16);
    lbl.set_margin_bottom(8);
    lbl.set_wrap(true);
    dlg.content_area().append(&lbl);
    let cb: Rc<RefCell<Option<Box<dyn FnOnce(ops::ConflictPolicy)>>>> =
        Rc::new(RefCell::new(Some(Box::new(cb))));
    dlg.connect_response(move |d, resp| {
        d.destroy();
        let policy = match resp {
            gtk::ResponseType::Yes => Some(ops::ConflictPolicy::Overwrite),
            gtk::ResponseType::No => Some(ops::ConflictPolicy::Skip),
            gtk::ResponseType::Apply => Some(ops::ConflictPolicy::Rename),
            _ => None,
        };
        if let Some(p) = policy {
            if let Some(f) = cb.borrow_mut().take() {
                f(p);
            }
        }
    });
    dlg.show();
}

fn start_transfer(
    files: Vec<gio::File>,
    dest: gio::File,
    cut: bool,
    win: &adw::ApplicationWindow,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
) {
    if files.is_empty() {
        return;
    }
    let files_c = files.clone();
    let dest_c = dest.clone();
    let win_c = win.clone();
    let st = state.clone();
    let r = refresh.clone();
    run_bg(
        move || {
            let mut count = 0usize;
            for f in &files_c {
                if let Some(name) = f.basename() {
                    if dest_c
                        .child(&name)
                        .query_exists(None::<&gio::Cancellable>)
                    {
                        count += 1;
                    }
                }
            }
            count
        },
        move |conflicts| {
            if conflicts == 0 {
                perform_transfer(
                    files,
                    dest,
                    cut,
                    ops::ConflictPolicy::Overwrite,
                    &win_c,
                    &st,
                    &r,
                );
            } else {
                let win2 = win_c.clone();
                let st2 = st.clone();
                let r2 = r.clone();
                let dest2 = dest.clone();
                prompt_conflict(&win_c, conflicts, move |policy| {
                    perform_transfer(files, dest2, cut, policy, &win2, &st2, &r2);
                });
            }
        },
    );
}

fn show_transfer_dialog(
    win: &adw::ApplicationWindow,
    cut: bool,
    total: usize,
) -> (gtk::Window, gtk::Label) {
    let title = if cut {
        "Moviendo archivos"
    } else {
        "Copiando archivos"
    };
    let dlg = gtk::Window::builder()
        .title(title)
        .modal(true)
        .resizable(false)
        .build();
    dlg.set_transient_for(Some(win));
    dlg.set_default_size(360, -1);
    let header = gtk::HeaderBar::new();
    header.set_show_title_buttons(false);
    let header_title = gtk::Label::new(Some(title));
    header_title.add_css_class("title");
    header.set_title_widget(Some(&header_title));
    dlg.set_titlebar(Some(&header));

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 12);
    vbox.set_margin_start(18);
    vbox.set_margin_end(18);
    vbox.set_margin_top(18);
    vbox.set_margin_bottom(18);
    let spinner = gtk::Spinner::new();
    spinner.set_size_request(32, 32);
    spinner.set_halign(gtk::Align::Center);
    spinner.start();
    let verb = if cut { "Moviendo" } else { "Copiando" };
    let label = gtk::Label::new(Some(&format!(
        "{verb} {total} elemento{}…",
        if total == 1 { "" } else { "s" }
    )));
    label.set_halign(gtk::Align::Center);
    label.set_justify(gtk::Justification::Center);
    label.set_wrap(true);
    label.set_max_width_chars(40);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    vbox.append(&spinner);
    vbox.append(&label);
    dlg.set_child(Some(&vbox));
    dlg.present();
    (dlg, label)
}

enum TransferEvent {
    Progress {
        done: usize,
        total: usize,
        name: String,
    },
    Finished(Vec<(Option<PathBuf>, String)>),
}

fn perform_transfer(
    files: Vec<gio::File>,
    dest: gio::File,
    cut: bool,
    policy: ops::ConflictPolicy,
    win: &adw::ApplicationWindow,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
) {
    let total = files.len();
    let (dialog, label) = show_transfer_dialog(win, cut, total);
    let (tx, rx) = std::sync::mpsc::channel::<TransferEvent>();
    let files_c = files.clone();
    let dest_c = dest.clone();
    std::thread::spawn(move || {
        let total = files_c.len();
        let mut failed: Vec<(Option<PathBuf>, String)> = Vec::new();
        for (idx, src) in files_c.iter().enumerate() {
            let name = src
                .basename()
                .map(|b| b.to_string_lossy().into_owned())
                .unwrap_or_default();
            let _ = tx.send(TransferEvent::Progress {
                done: idx,
                total,
                name,
            });
            let res = if cut {
                ops::move_entry(src, &dest_c, policy)
            } else {
                ops::copy_entry(src, &dest_c, policy)
            };
            if let Err(e) = res {
                failed.push((src.path(), e));
            }
        }
        let _ = tx.send(TransferEvent::Finished(failed));
    });

    let win_c = win.clone();
    let st = state.clone();
    let r = refresh.clone();
    glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
        let verb = if cut { "Moviendo" } else { "Copiando" };
        loop {
            match rx.try_recv() {
                Ok(TransferEvent::Progress { done, total, name }) => {
                    if name.is_empty() {
                        label.set_text(&format!("{verb} {} de {total}…", done + 1));
                    } else {
                        label.set_text(&format!("{verb} {} de {total}…\n{name}", done + 1));
                    }
                }
                Ok(TransferEvent::Finished(failed)) => {
                    dialog.close();
                    if failed.is_empty() {
                        if cut {
                            st.borrow_mut().clipboard.clear();
                        }
                        r();
                        return glib::ControlFlow::Break;
                    }
                    let perm: Vec<PathBuf> = failed
                        .iter()
                        .filter(|(_, m)| ops::is_permission_error(m))
                        .filter_map(|(p, _)| p.clone())
                        .collect();
                    if !perm.is_empty() && perm.len() == failed.len() {
                        if let Some(dest_local) = dest.path() {
                            let mut v = perm;
                            v.push(dest_local);
                            ask_admin(
                                &win_c,
                                "Se necesita permiso de administrador",
                                "Sin permiso para completar la operación.\n\n¿Reintentar como administrador?",
                                if cut { "move" } else { "copy" },
                                v,
                            );
                        } else {
                            show_error(&win_c, &format!("No se pudo completar:\n{}", failed[0].1));
                        }
                    } else {
                        show_error(&win_c, &format!("No se pudo completar:\n{}", failed[0].1));
                    }
                    r();
                    return glib::ControlFlow::Break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    return glib::ControlFlow::Continue;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    dialog.close();
                    return glib::ControlFlow::Break;
                }
            }
        }
    });
}

fn toggle_view(state: &Rc<RefCell<State>>, ui: &Ui, save: &Rc<dyn Fn()>) {
    let grid = {
        let mut s = state.borrow_mut();
        s.grid_mode = !s.grid_mode;
        s.grid_mode
    };
    ui.stack
        .set_visible_child_name(if grid { "grid" } else { "list" });
    set_button_icon(
        &ui.btn_view,
        if grid {
            "view-list-symbolic"
        } else {
            "view-grid-symbolic"
        },
    );
    save();
}

fn apply_icon_size(state: &Rc<RefCell<State>>, ui: &Ui, thumbs: &ThumbCache) {
    let size = state.borrow().icon_size;
    ui.list_view.set_factory(Some(&list_factory(
        ui.selection.clone(),
        (size / 2).max(28),
        thumbs.clone(),
    )));
    ui.grid_view.set_factory(Some(&grid_factory(
        ui.selection.clone(),
        size,
        thumbs.clone(),
    )));
}

fn add_actions(
    window: &adw::ApplicationWindow,
    state: &Rc<RefCell<State>>,
    refresh: &Rc<dyn Fn()>,
    sidebar: &Sidebar,
    save_cfg: &Rc<dyn Fn()>,
    ui: &Ui,
    thumbs: &ThumbCache,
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
            let current = st.borrow().current.clone();
            match current.path() {
                Some(d) => {
                    if let Err(e) = ops::open_terminal_here(&d) {
                        show_error(&win, &format!("{e:#}"));
                    }
                }
                None => show_error(&win, "No se puede abrir una terminal en una ubicación de red."),
            }
        });
    }
    window.add_action(&a_term);

    let a_paste = mk("paste");
    {
        let st = state.clone();
        let win = window.clone();
        let r = refresh.clone();
        a_paste.connect_activate(move |_, _| start_paste(&st, &win, &r));
    }
    window.add_action(&a_paste);

    let a_preview = mk("preview");
    {
        let st = state.clone();
        let win = window.clone();
        let sel = ui.selection.clone();
        a_preview.connect_activate(move |_, _| preview_selection(&win, &sel, &st));
    }
    window.add_action(&a_preview);

    let a_connect = mk("connect-network");
    {
        let st = state.clone();
        let win = window.clone();
        let r = refresh.clone();
        let sb = sidebar.clone();
        a_connect.connect_activate(move |_, _| {
            prompt_connect_network(&win, &st, &r, &sb);
        });
    }
    window.add_action(&a_connect);

    let initial_hidden = state.borrow().show_hidden;
    let hidden = gio::SimpleAction::new_stateful(
        "toggle-hidden",
        None,
        &initial_hidden.to_variant(),
    );
    {
        let st = state.clone();
        let r = refresh.clone();
        let save = save_cfg.clone();
        hidden.connect_activate(move |a, _| {
            let next = toggle_hidden(&st, &r, &save);
            a.set_state(&next.to_variant());
        });
    }
    window.add_action(&hidden);

    let add_sort = |name: &str, key: SortKey| {
        let a = mk(name);
        {
            let st = state.clone();
            let r = refresh.clone();
            let save = save_cfg.clone();
            a.connect_activate(move |_, _| {
                st.borrow_mut().sort_key = key;
                save();
                r();
            });
        }
        window.add_action(&a);
    };
    add_sort("sort-name", SortKey::Name);
    add_sort("sort-size", SortKey::Size);
    add_sort("sort-modified", SortKey::Modified);

    let a_rev = mk("sort-reverse");
    {
        let st = state.clone();
        let r = refresh.clone();
        let save = save_cfg.clone();
        a_rev.connect_activate(move |_, _| {
            {
                let mut s = st.borrow_mut();
                s.sort_desc = !s.sort_desc;
            }
            save();
            r();
        });
    }
    window.add_action(&a_rev);

    let a_view = mk("toggle-view");
    {
        let st = state.clone();
        let ui_c = ui.clone();
        let save = save_cfg.clone();
        a_view.connect_activate(move |_, _| toggle_view(&st, &ui_c, &save));
    }
    window.add_action(&a_view);

    for (name, size) in [("icon-80", 80), ("icon-96", 96), ("icon-112", 112)] {
        let a = mk(name);
        {
            let st = state.clone();
            let ui_c = ui.clone();
            let save = save_cfg.clone();
            let r = refresh.clone();
            let thumbs_c = thumbs.clone();
            a.connect_activate(move |_, _| {
                st.borrow_mut().icon_size = size;
                save();
                apply_icon_size(&st, &ui_c, &thumbs_c);
                r();
            });
        }
        window.add_action(&a);
    }
}

fn rename_selection(
    win: &adw::ApplicationWindow,
    sel: &gtk::MultiSelection,
    refresh: &Rc<dyn Fn()>,
) {
    let files = selected_files(sel);
    if files.len() == 1 {
        prompt_rename(win, &files[0], refresh);
    }
}

fn prompt_mkdir(state: &Rc<RefCell<State>>, win: &adw::ApplicationWindow, refresh: &Rc<dyn Fn()>) {
    let st = state.clone();
    let win_c = win.clone();
    let r = refresh.clone();
    prompt_name(win, "Carpeta nueva", "Nombre de la carpeta:", "", move |name| {
        let current = st.borrow().current.clone();
        match current.path() {
            Some(local) => {
                let dest = local.join(&name);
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
            }
            None => {
                let dest = current.child(&name);
                let win2 = win_c.clone();
                let r2 = r.clone();
                run_bg(
                    move || {
                        dest.make_directory(None::<&gio::Cancellable>)
                            .map_err(|e| e.to_string())
                    },
                    move |res| match res {
                        Ok(()) => r2(),
                        Err(e) => show_error(&win2, &format!("No se pudo crear:\n{e}")),
                    },
                );
            }
        }
    });
}

fn prompt_touch(state: &Rc<RefCell<State>>, win: &adw::ApplicationWindow, refresh: &Rc<dyn Fn()>) {
    let st = state.clone();
    let win_c = win.clone();
    let r = refresh.clone();
    prompt_name(win, "Archivo nuevo", "Nombre del archivo:", "", move |name| {
        let current = st.borrow().current.clone();
        match current.path() {
            Some(local) => {
                let dest = local.join(&name);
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
            }
            None => {
                let dest = current.child(&name);
                let win2 = win_c.clone();
                let r2 = r.clone();
                run_bg(
                    move || {
                        let stream = dest
                            .create(
                                gio::FileCreateFlags::NONE,
                                None::<&gio::Cancellable>,
                            )
                            .map_err(|e| e.to_string())?;
                        drop(stream);
                        Ok(())
                    },
                    move |res: Result<(), String>| match res {
                        Ok(()) => r2(),
                        Err(e) => show_error(&win2, &format!("No se pudo crear:\n{e}")),
                    },
                );
            }
        }
    });
}

fn prompt_rename(
    win: &adw::ApplicationWindow,
    file: &gio::File,
    refresh: &Rc<dyn Fn()>,
) {
    let current = file
        .basename()
        .map(|b| b.to_string_lossy().into_owned())
        .unwrap_or_default();
    let win_c = win.clone();
    let r = refresh.clone();
    let f = file.clone();
    let old_local = file.path();
    prompt_name(
        win,
        "Renombrar",
        "Nuevo nombre:",
        &current,
        move |name| {
            let new_local = old_local
                .as_ref()
                .map(|p| p.parent().unwrap_or(Path::new("/")).join(&name));
            let f2 = f.clone();
            let f_show = f.clone();
            let name2 = name.clone();
            let win2 = win_c.clone();
            let r2 = r.clone();
            run_bg(
                move || ops::rename_file(&f2, &name2),
                move |res| match res {
                    Ok(()) => r2(),
                    Err(e) if ops::is_permission_error(&e) => {
                        if let (Some(src), Some(dst)) = (f_show.path(), new_local) {
                            ask_admin(
                                &win2,
                                "Se necesita permiso de administrador",
                                "Sin permiso para renombrar.\n\n¿Reintentar como administrador?",
                                "rename",
                                vec![src, dst],
                            );
                            r2();
                        } else {
                            show_error(&win2, &format!("No se pudo renombrar:\n{e}"));
                        }
                    }
                    Err(e) => show_error(&win2, &format!("No se pudo renombrar:\n{e}")),
                },
            );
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
    dlg.set_default_size(360, -1);
    dlg.set_resizable(false);
    let content = dlg.content_area();
    let lbl = gtk::Label::new(Some(label));
    lbl.set_halign(gtk::Align::Start);
    lbl.set_margin_start(12);
    lbl.set_margin_end(12);
    lbl.set_margin_top(12);
    let entry = gtk::Entry::new();
    entry.set_text(initial);
    entry.set_width_chars(28);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_encoding() {
        assert_eq!(encode_uri_component("mi carpeta"), "mi%20carpeta");
        assert_eq!(encode_uri_component("usuario@host"), "usuario%40host");
        assert_eq!(encode_uri_path_segment("mi%20carpeta"), "mi%20carpeta");
        assert_eq!(encode_uri_path_segment("mi carpeta"), "mi%20carpeta");
    }

    #[test]
    fn network_labels() {
        assert_eq!(network_label("smb://nas/public/"), "nas/public");
        assert_eq!(network_label("ftp://192.168.1.5"), "192.168.1.5");
        assert!(is_network_uri("smb://nas/share"));
        assert!(is_network_uri("ftp://host/dir"));
        assert!(is_network_uri("sftp://host"));
        assert!(!is_network_uri("file:///home"));
    }

    #[test]
    fn priv_op_validation() {
        assert!(validate_priv_op("delete", &[PathBuf::from("/")]).is_err());
        assert!(validate_priv_op("delete", &[PathBuf::from("/home")]).is_err());
        assert!(validate_priv_op("delete", &[PathBuf::from("/home/user/x")]).is_ok());
        assert!(validate_priv_op("delete", &[PathBuf::from("relativo")]).is_err());
        assert!(validate_priv_op("delete", &[PathBuf::from("/home/user/../../etc")]).is_err());
        assert!(validate_priv_op("mkdir", &[]).is_err());
        assert!(validate_priv_op("rename", &[PathBuf::from("/a")]).is_err());
        assert!(validate_priv_op("rename", &[PathBuf::from("/a"), PathBuf::from("/b")]).is_ok());
        assert!(validate_priv_op("unknown", &[PathBuf::from("/a")]).is_err());
    }

    #[test]
    fn location_parsing() {
        let remote = location_from_text("smb://nas/public");
        assert_eq!(remote.uri().trim_end_matches('/'), "smb://nas/public");
        let local = location_from_text("/tmp");
        assert_eq!(local.path(), Some(PathBuf::from("/tmp")));
    }

    #[test]
    fn gvfs_paths_are_pretty() {
        let p = "/run/user/1000/gvfs/smb-share:server=192.168.100.26,share=almacen/carpeta%20uno";
        assert_eq!(
            gvfs_display(p).as_deref(),
            Some("smb://192.168.100.26/almacen/carpeta uno")
        );
        assert_eq!(
            gvfs_display("/run/user/1000/gvfs/ftp:host=nas.local/dir").as_deref(),
            Some("ftp://nas.local/dir")
        );
        assert_eq!(gvfs_display("/home/user/Documentos"), None);
    }

    #[test]
    fn network_uri_building() {
        assert_eq!(
            build_network_uri("smb", "192.168.1.10", "public", "").unwrap(),
            "smb://192.168.1.10/public"
        );
        assert_eq!(
            build_network_uri("smb", "smb://192.168.1.10/public", "", "").unwrap(),
            "smb://192.168.1.10/public"
        );
        assert_eq!(
            build_network_uri("smb", "smb://usuario@192.168.1.10/public", "", "").unwrap(),
            "smb://usuario@192.168.1.10/public"
        );
        assert_eq!(
            build_network_uri("smb", "192.168.1.10", "mi carpeta/docs", "juan perez").unwrap(),
            "smb://juan%20perez@192.168.1.10/mi%20carpeta/docs"
        );
        assert_eq!(
            build_network_uri("smb", "\\\\192.168.1.10\\public", "", "").unwrap(),
            "smb://192.168.1.10/public"
        );
        assert_eq!(
            build_network_uri("smb", "192.168.1.10/compartida", "", "").unwrap(),
            "smb://192.168.1.10/compartida"
        );
        assert!(build_network_uri("smb", "", "public", "").is_err());
    }

    #[test]
    fn network_uri_normalization() {
        assert_eq!(
            normalize_network_uri("smb://nas/mi carpeta").as_deref(),
            Some("smb://nas/mi%20carpeta")
        );
        assert_eq!(
            normalize_network_uri("cifs://nas/public").as_deref(),
            Some("smb://nas/public")
        );
        let unc = location_from_text("\\\\nas\\public");
        assert_eq!(unc.uri().trim_end_matches('/'), "smb://nas/public");
    }

    #[test]
    fn removable_device_paths() {
        assert!(is_media_path(Path::new("/run/media/ana/USB")));
        assert!(is_media_path(Path::new("/media/ana/USB")));
        assert!(!is_media_path(Path::new("/mnt/usb")));
        assert!(!is_media_path(Path::new("/home/ana")));
        assert!(is_system_mount_path(Path::new("/")));
        assert!(is_system_mount_path(Path::new("/boot")));
        assert!(is_system_mount_path(Path::new("/run/user")));
        assert!(is_system_mount_path(Path::new("/run/user/1000/gvfs")));
        assert!(!is_system_mount_path(Path::new("/run/media/ana/USB")));
        assert!(!is_system_mount_path(Path::new("/media/ana/USB")));
    }

    #[test]
    fn external_device_uris() {
        assert!(is_external_volume_uri("mtp://MediaTek_Oilsky_M308_0123456789ABCDEF/"));
        assert!(is_external_volume_uri("gphoto2://[usb:001,002]/"));
        assert!(!is_external_volume_uri("file:///run/media/ana/USB"));
        assert!(!is_external_volume_uri("smb://nas/public"));
        assert!(!is_external_volume_uri("/run/media/ana/USB"));
    }

    #[test]
    fn pinned_entries() {
        assert_eq!(pinned_label("/home/ana/Proyectos"), "Proyectos");
        assert_eq!(pinned_label("smb://nas/public/"), "nas/public");
        assert_eq!(pinned_label("/"), "/");
        assert_eq!(
            pinned_entry_from_path(Path::new("/home/ana/Proyectos")),
            "/home/ana/Proyectos"
        );
        assert_eq!(
            pinned_entry_from_path(Path::new(
                "/run/user/1000/gvfs/smb-share:server=192.168.100.26,share=almacen"
            )),
            "smb://192.168.100.26/almacen"
        );
    }

    #[test]
    fn gvfs_mount_uris() {
        let p =
            "/run/user/1000/gvfs/smb-share:server=192.168.100.26,share=mi%20carpeta/carpeta%20uno";
        assert_eq!(
            gvfs_uri(p).as_deref(),
            Some("smb://192.168.100.26/mi%20carpeta/carpeta%20uno")
        );
        assert_eq!(
            gvfs_display(p).as_deref(),
            Some("smb://192.168.100.26/mi carpeta/carpeta uno")
        );
        assert_eq!(
            network_uri_key("smb://user@nas/public/"),
            "smb://nas/public"
        );
    }
}
