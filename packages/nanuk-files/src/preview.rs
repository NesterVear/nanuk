use std::cell::RefCell;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::gdk;
use gtk::{gdk_pixbuf, gio, glib};

const MAX_TEXT_BYTES: u64 = 512 * 1024;

pub struct Request {
    pub uri: String,
    pub name: String,
    pub content_type: String,
    pub is_dir: bool,
    pub icon: Option<gio::Icon>,
}

#[derive(Clone)]
pub struct PreviewController {
    inner: Rc<RefCell<Option<Preview>>>,
}

impl PreviewController {
    pub fn new() -> Self {
        PreviewController {
            inner: Rc::new(RefCell::new(None)),
        }
    }

    pub fn show(&self, parent: &adw::ApplicationWindow, req: Request) {
        let preview = {
            let mut slot = self.inner.borrow_mut();
            match slot.as_ref() {
                Some(p) => p.clone(),
                None => {
                    let p = Preview::new(parent);
                    *slot = Some(p.clone());
                    p
                }
            }
        };
        preview.toggle_or_show(req);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    None,
    Image,
    Svg,
    Pdf,
    Office,
    Text,
}

struct PdfState {
    pdf_path: PathBuf,
    pages: usize,
    page: usize,
}

struct LoadState {
    uri: Option<String>,
    kind: Kind,
    gen: u64,
    cancel: Option<gio::Cancellable>,
    page_gen: u64,
    temp_dir: Option<PathBuf>,
    pdf: Option<PdfState>,
}

#[derive(Clone)]
struct Preview {
    inner: Rc<PreviewInner>,
}

struct PreviewInner {
    window: adw::Window,
    title: gtk::Label,
    stack: gtk::Stack,
    image: gtk::Picture,
    pdf_picture: gtk::Picture,
    pdf_prev: gtk::Button,
    pdf_next: gtk::Button,
    pdf_label: gtk::Label,
    text_view: gtk::TextView,
    text_scroll: gtk::ScrolledWindow,
    message_icon: gtk::Image,
    message_label: gtk::Label,
    spinner: gtk::Spinner,
    loading_label: gtk::Label,
    open_button: gtk::Button,
    self_ref: RefCell<Option<Weak<PreviewInner>>>,
    state: RefCell<LoadState>,
}

fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "tif"
            | "tiff"
            | "avif"
            | "heic"
            | "heif"
            | "ico"
            | "jxl"
    )
}

fn is_office_ext(ext: &str) -> bool {
    matches!(
        ext,
        "doc"
            | "docx"
            | "docm"
            | "odt"
            | "odf"
            | "rtf"
            | "xls"
            | "xlsx"
            | "xlsm"
            | "ods"
            | "ppt"
            | "pptx"
            | "pptm"
            | "odp"
            | "odg"
    )
}

fn is_office_mime(ct: &str) -> bool {
    if ct.starts_with("application/vnd.oasis.opendocument.") {
        return true;
    }
    if ct.starts_with("application/vnd.openxmlformats-officedocument.") {
        return true;
    }
    matches!(
        ct,
        "application/msword"
            | "application/vnd.ms-excel"
            | "application/vnd.ms-powerpoint"
            | "application/rtf"
            | "application/x-rtf"
            | "text/rtf"
    )
}

fn detect_kind(content_type: &str, name: &str) -> Kind {
    let ct = content_type.trim().to_ascii_lowercase();
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();

    if ct == "image/svg+xml" || ext == "svg" {
        return Kind::Svg;
    }
    if ct.starts_with("image/") || is_image_ext(&ext) {
        return Kind::Image;
    }
    if ct == "application/pdf" || ext == "pdf" {
        return Kind::Pdf;
    }
    if is_office_mime(&ct) || is_office_ext(&ext) {
        return Kind::Office;
    }
    let text_mime = ct.starts_with("text/")
        || matches!(
            ct.as_str(),
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-sh"
                | "application/x-shellscript"
                | "application/x-yaml"
                | "application/toml"
                | "inode/x-empty"
        );
    let text_ext = matches!(
        ext.as_str(),
        "txt"
            | "md"
            | "markdown"
            | "log"
            | "conf"
            | "cfg"
            | "ini"
            | "toml"
            | "yaml"
            | "yml"
            | "json"
            | "xml"
            | "csv"
            | "tsv"
            | "sh"
            | "bash"
            | "zsh"
            | "rs"
            | "py"
            | "js"
            | "ts"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "css"
            | "html"
            | "htm"
            | "lua"
            | "sql"
    );
    if text_mime || text_ext {
        return Kind::Text;
    }
    Kind::None
}

fn office_ext(name: &str, content_type: &str) -> String {
    if let Some((_, e)) = name.rsplit_once('.') {
        let e = e.to_ascii_lowercase();
        if !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()) {
            return e;
        }
    }
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("spreadsheetml")
        || ct.contains("ms-excel")
        || ct.contains("opendocument.spreadsheet")
    {
        return "xlsx".into();
    }
    if ct.contains("presentationml")
        || ct.contains("ms-powerpoint")
        || ct.contains("opendocument.presentation")
    {
        return "pptx".into();
    }
    if ct.contains("rtf") {
        return "rtf".into();
    }
    if ct.contains("opendocument.graphics") {
        return "odg".into();
    }
    "docx".into()
}

fn preview_max_dim(window: &adw::Window) -> i32 {
    let scale = window.scale_factor().max(1);
    (1400 * scale).clamp(800, 4096)
}

fn parse_pdf_pages(text: &str) -> Option<usize> {
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("Pages:") {
            if let Ok(n) = rest.trim().parse::<usize>() {
                if n > 0 {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn local_input(uri: &str, dir: &Path, copy_name: &str) -> Result<PathBuf, String> {
    let file = gio::File::for_uri(uri);
    if let Some(p) = file.path() {
        if p.is_file() {
            return Ok(p);
        }
    }
    let dest = dir.join(copy_name);
    let dst = gio::File::for_path(&dest);
    file.copy(
        &dst,
        gio::FileCopyFlags::OVERWRITE,
        None::<&gio::Cancellable>,
        None,
    )
    .map_err(|e| format!("No se pudo leer el archivo remoto:\n{e}"))?;
    Ok(dest)
}

fn pdf_pages(pdf: &Path) -> Result<usize, String> {
    let out = Command::new("pdfinfo")
        .arg(pdf)
        .output()
        .map_err(|e| format!("No se pudo ejecutar pdfinfo (¿falta poppler?): {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "No se pudo leer el PDF (¿protegido con contraseña?).\n{}",
            stderr.trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_pdf_pages(&text)
        .ok_or_else(|| "No se pudo leer el número de páginas del PDF.".to_string())
}

fn prepare_pdf(
    uri: &str,
    dir: &Path,
    convert_office: bool,
    ext_hint: &str,
) -> Result<(PathBuf, usize), String> {
    let copy_name = if convert_office {
        format!("input.{ext_hint}")
    } else {
        "input.pdf".to_string()
    };
    let input = local_input(uri, dir, &copy_name)?;
    let pdf_path = if convert_office {
        let profile = dir.join("lo-profile");
        std::fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
        let profile_uri = gio::File::for_path(&profile).uri().to_string();
        let out = Command::new("soffice")
            .arg("--headless")
            .arg("--norestore")
            .arg("--nologo")
            .arg(format!("-env:UserInstallation={profile_uri}"))
            .arg("--convert-to")
            .arg("pdf")
            .arg("--outdir")
            .arg(dir)
            .arg(&input)
            .output()
            .map_err(|e| format!("No se pudo ejecutar LibreOffice: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "LibreOffice no pudo convertir el documento.\n{}",
                stderr.trim()
            ));
        }
        let stem = input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("input");
        let candidate = dir.join(format!("{stem}.pdf"));
        if !candidate.is_file() {
            return Err("LibreOffice no generó el PDF para la vista previa.".into());
        }
        candidate
    } else {
        input
    };
    let pages = pdf_pages(&pdf_path)?;
    Ok((pdf_path, pages))
}

fn render_pdf_page_to_png(
    pdf: &Path,
    page: usize,
    max: i32,
    out_prefix: &Path,
) -> Result<(), String> {
    let out = Command::new("pdftoppm")
        .arg("-png")
        .arg("-singlefile")
        .arg("-f")
        .arg(page.to_string())
        .arg("-l")
        .arg(page.to_string())
        .arg("-scale-to")
        .arg(max.to_string())
        .arg(pdf)
        .arg(out_prefix)
        .output()
        .map_err(|e| format!("No se pudo ejecutar pdftoppm (¿falta poppler?): {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "No se pudo renderizar la página del PDF.\n{}",
            stderr.trim()
        ));
    }
    if !out_prefix.with_extension("png").is_file() {
        return Err("pdftoppm no generó la imagen de la página.".into());
    }
    Ok(())
}

fn svg_to_png(uri: &str, dir: &Path, out_png: &Path, max: i32) -> Result<(), String> {
    let input = local_input(uri, dir, "input.svg")?;
    let out = Command::new("rsvg-convert")
        .arg("-w")
        .arg(max.to_string())
        .arg("-h")
        .arg(max.to_string())
        .arg("-a")
        .arg("-o")
        .arg(out_png)
        .arg(&input)
        .output()
        .map_err(|e| format!("No se pudo ejecutar rsvg-convert (¿falta librsvg?): {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("No se pudo convertir el SVG.\n{}", stderr.trim()));
    }
    Ok(())
}

fn read_text_limited(uri: &str) -> Result<(String, bool), String> {
    let file = gio::File::for_uri(uri);
    let mut bytes: Vec<u8> = Vec::new();
    if let Some(p) = file.path() {
        let f =
            std::fs::File::open(&p).map_err(|e| format!("No se pudo abrir el archivo:\n{e}"))?;
        f.take(MAX_TEXT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
    } else {
        let stream = file
            .read(None::<&gio::Cancellable>)
            .map_err(|e| format!("No se pudo leer el archivo:\n{e}"))?;
        let mut reader = stream.into_read();
        reader
            .by_ref()
            .take(MAX_TEXT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
    }
    let truncated = bytes.len() as u64 > MAX_TEXT_BYTES;
    if truncated {
        bytes.truncate(MAX_TEXT_BYTES as usize);
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok((text, truncated))
}

fn load_pixbuf_async<F>(file: gio::File, max: i32, cancel: gio::Cancellable, done: F)
where
    F: FnOnce(Result<gdk_pixbuf::Pixbuf, glib::Error>) + 'static,
{
    let cancel_p = cancel.clone();
    file.read_async(glib::Priority::DEFAULT, Some(&cancel), move |res| {
        let stream = match res {
            Ok(s) => s,
            Err(e) => {
                done(Err(e));
                return;
            }
        };
        gdk_pixbuf::Pixbuf::from_stream_at_scale_async(
            &stream,
            max,
            max,
            true,
            Some(&cancel_p),
            move |res| done(res),
        );
    });
}

impl Preview {
    fn new(parent: &adw::ApplicationWindow) -> Self {
        let window = adw::Window::builder()
            .title("Vista previa")
            .transient_for(parent)
            .modal(false)
            .destroy_with_parent(true)
            .default_width(780)
            .default_height(580)
            .build();
        window.set_hide_on_close(true);
        window.add_css_class("background");
        window.add_css_class("preview-surface");

        let provider = gtk::CssProvider::new();
        provider.load_from_data(".preview-surface { background-color: #000000; color: #ffffff; }");
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }

        let header = adw::HeaderBar::new();
        let title = gtk::Label::new(Some("Vista previa"));
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.add_css_class("title");
        let open_button = gtk::Button::with_label("Abrir");
        open_button.set_tooltip_text(Some("Abrir con la aplicación predeterminada"));
        header.pack_end(&open_button);
        header.set_title_widget(Some(&title));

        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.add_top_bar(&header);

        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.add_css_class("preview-surface");

        let loading = gtk::Box::new(gtk::Orientation::Vertical, 12);
        loading.set_halign(gtk::Align::Center);
        loading.set_valign(gtk::Align::Center);
        loading.set_hexpand(true);
        loading.set_vexpand(true);
        let spinner = gtk::Spinner::new();
        spinner.set_size_request(32, 32);
        spinner.set_halign(gtk::Align::Center);
        let loading_label = gtk::Label::new(Some("Cargando…"));
        loading_label.set_justify(gtk::Justification::Center);
        loading.append(&spinner);
        loading.append(&loading_label);
        stack.add_named(&loading, Some("loading"));

        let image = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        stack.add_named(&image, Some("image"));

        let pdf_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        pdf_box.set_hexpand(true);
        pdf_box.set_vexpand(true);
        let pdf_nav = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        pdf_nav.set_halign(gtk::Align::Center);
        pdf_nav.set_margin_top(8);
        pdf_nav.set_margin_bottom(4);
        let pdf_prev = crate::icon_button("go-previous-symbolic", 18, "Página anterior");
        let pdf_next = crate::icon_button("go-next-symbolic", 18, "Página siguiente");
        let pdf_label = gtk::Label::new(Some("Página 1 de 1"));
        pdf_nav.append(&pdf_prev);
        pdf_nav.append(&pdf_label);
        pdf_nav.append(&pdf_next);
        let pdf_picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .can_shrink(true)
            .hexpand(true)
            .vexpand(true)
            .build();
        pdf_box.append(&pdf_nav);
        pdf_box.append(&pdf_picture);
        stack.add_named(&pdf_box, Some("pdf"));

        let text_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .build();
        let text_view = gtk::TextView::new();
        text_view.set_editable(false);
        text_view.set_cursor_visible(false);
        text_view.set_monospace(true);
        text_view.set_wrap_mode(gtk::WrapMode::WordChar);
        text_view.set_left_margin(14);
        text_view.set_right_margin(14);
        text_view.set_top_margin(12);
        text_view.set_bottom_margin(12);
        text_scroll.set_child(Some(&text_view));
        stack.add_named(&text_scroll, Some("text"));

        let message_box = gtk::Box::new(gtk::Orientation::Vertical, 14);
        message_box.set_halign(gtk::Align::Center);
        message_box.set_valign(gtk::Align::Center);
        message_box.set_margin_start(24);
        message_box.set_margin_end(24);
        message_box.set_margin_top(24);
        message_box.set_margin_bottom(24);
        let message_icon = gtk::Image::new();
        message_icon.set_pixel_size(64);
        message_icon.set_halign(gtk::Align::Center);
        let message_label = gtk::Label::new(None);
        message_label.set_wrap(true);
        message_label.set_justify(gtk::Justification::Center);
        message_label.set_max_width_chars(48);
        message_box.append(&message_icon);
        message_box.append(&message_label);
        stack.add_named(&message_box, Some("message"));

        stack.set_visible_child_name("loading");
        toolbar_view.set_content(Some(&stack));
        window.set_content(Some(&toolbar_view));

        let inner = Rc::new(PreviewInner {
            window,
            title,
            stack,
            image,
            pdf_picture,
            pdf_prev,
            pdf_next,
            pdf_label,
            text_view,
            text_scroll,
            message_icon,
            message_label,
            spinner,
            loading_label,
            open_button,
            self_ref: RefCell::new(None),
            state: RefCell::new(LoadState {
                uri: None,
                kind: Kind::None,
                gen: 0,
                cancel: None,
                page_gen: 0,
                temp_dir: None,
                pdf: None,
            }),
        });
        *inner.self_ref.borrow_mut() = Some(Rc::downgrade(&inner));

        {
            let weak = Rc::downgrade(&inner);
            inner.open_button.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.open_current();
                }
            });
        }
        {
            let weak = Rc::downgrade(&inner);
            inner.pdf_prev.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.pdf_step(-1);
                }
            });
        }
        {
            let weak = Rc::downgrade(&inner);
            inner.pdf_next.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.pdf_step(1);
                }
            });
        }
        {
            let weak = Rc::downgrade(&inner);
            let key = gtk::EventControllerKey::new();
            key.connect_key_pressed(move |_, keyval, _, _| {
                let Some(inner) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                use gdk::Key;
                match keyval {
                    Key::Escape | Key::space | Key::q => {
                        inner.window.close();
                        glib::Propagation::Stop
                    }
                    Key::Left | Key::KP_Left => {
                        inner.pdf_step(-1);
                        glib::Propagation::Stop
                    }
                    Key::Right | Key::KP_Right => {
                        inner.pdf_step(1);
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                }
            });
            inner.window.add_controller(key);
        }

        Preview { inner }
    }

    fn toggle_or_show(&self, req: Request) {
        let inner = &self.inner;
        let visible = inner.window.is_visible();
        let same = inner.state.borrow().uri.as_deref() == Some(req.uri.as_str());
        if visible && same {
            inner.window.close();
            return;
        }
        inner.show_file(req);
    }
}

impl PreviewInner {
    fn is_current(&self, gen: u64) -> bool {
        self.state.borrow().gen == gen
    }

    fn is_current_page(&self, gen: u64, page_gen: u64) -> bool {
        let st = self.state.borrow();
        st.gen == gen && st.page_gen == page_gen
    }

    fn set_page(&self, name: &str) {
        if name == "loading" {
            self.spinner.start();
        } else {
            self.spinner.stop();
        }
        self.stack.set_visible_child_name(name);
    }

    fn show_loading(&self, text: &str) {
        self.loading_label.set_text(text);
        self.set_page("loading");
    }

    fn show_message(&self, icon: Option<&gio::Icon>, text: &str) {
        match icon {
            Some(ic) => {
                self.message_icon.set_from_gicon(ic);
                self.message_icon.set_pixel_size(96);
            }
            None => {
                self.message_icon
                    .set_icon_name(Some("dialog-information-symbolic"));
                self.message_icon.set_pixel_size(64);
            }
        }
        self.message_label.set_text(text);
        self.set_page("message");
    }

    fn show_error_message(&self, text: &str) {
        self.message_icon
            .set_icon_name(Some("dialog-error-symbolic"));
        self.message_icon.set_pixel_size(64);
        self.message_label.set_text(text);
        self.set_page("message");
    }

    fn fail(&self, gen: u64, text: &str) {
        if self.is_current(gen) {
            self.show_error_message(text);
        }
    }

    fn open_current(&self) {
        let uri = self.state.borrow().uri.clone();
        if let Some(uri) = uri {
            let file = gio::File::for_uri(&uri);
            if let Err(e) = crate::ops::open_file(&file) {
                crate::show_error(&self.window, &format!("No se pudo abrir:\n{e:#}"));
            }
        }
    }

    fn make_temp_dir(&self, gen: u64) -> PathBuf {
        let mut st = self.state.borrow_mut();
        if let Some(old) = st.temp_dir.take() {
            let _ = std::fs::remove_dir_all(old);
        }
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let dir = base
            .join(format!("nanuk-files-preview-{}", std::process::id()))
            .join(gen.to_string());
        let _ = std::fs::create_dir_all(&dir);
        st.temp_dir = Some(dir.clone());
        dir
    }

    fn show_file(&self, req: Request) {
        let gen = {
            let mut st = self.state.borrow_mut();
            if let Some(c) = st.cancel.take() {
                c.cancel();
            }
            if let Some(old) = st.temp_dir.take() {
                let _ = std::fs::remove_dir_all(old);
            }
            st.gen = st.gen.wrapping_add(1);
            st.page_gen = st.page_gen.wrapping_add(1);
            st.uri = Some(req.uri.clone());
            st.kind = Kind::None;
            st.pdf = None;
            st.gen
        };

        self.title.set_text(&req.name);
        self.window.set_title(Some(&req.name));
        self.image.set_pixbuf(None);
        self.pdf_picture.set_pixbuf(None);
        self.text_view.buffer().set_text("");
        self.open_button.set_sensitive(!req.is_dir);
        self.window.present();

        if req.is_dir {
            self.show_message(req.icon.as_ref(), "Carpeta");
            return;
        }

        let kind = detect_kind(&req.content_type, &req.name);
        match kind {
            Kind::Image => self.load_image(req, gen),
            Kind::Svg => self.load_svg(req, gen),
            Kind::Pdf => self.load_pdf(req, gen, false),
            Kind::Office => self.load_pdf(req, gen, true),
            Kind::Text => self.load_text(req, gen),
            Kind::None => self.show_message(
                req.icon.as_ref(),
                &format!(
                    "No hay vista previa para este tipo de archivo.\n{}",
                    req.name
                ),
            ),
        }
    }

    fn load_image(&self, req: Request, gen: u64) {
        self.show_loading("Cargando imagen…");
        let max = preview_max_dim(&self.window);
        let cancel = gio::Cancellable::new();
        self.state.borrow_mut().cancel = Some(cancel.clone());
        let file = gio::File::for_uri(&req.uri);
        let cancel_read = cancel.clone();
        let preview_read = self.inner_handle();
        file.read_async(glib::Priority::DEFAULT, Some(&cancel_read), move |res| {
            if !preview_read.is_current(gen) {
                return;
            }
            let stream = match res {
                Ok(s) => s,
                Err(e) => {
                    preview_read.fail(gen, &format!("No se pudo leer la imagen:\n{e}"));
                    return;
                }
            };
            let preview_pb = preview_read.clone();
            gdk_pixbuf::Pixbuf::from_stream_at_scale_async(
                &stream,
                max,
                max,
                true,
                Some(&cancel),
                move |res| {
                    if !preview_pb.is_current(gen) {
                        return;
                    }
                    match res {
                        Ok(pb) => {
                            preview_pb.image.set_pixbuf(Some(&pb));
                            preview_pb.set_page("image");
                        }
                        Err(e) => {
                            preview_pb.fail(gen, &format!("No se pudo decodificar la imagen:\n{e}"))
                        }
                    }
                },
            );
        });
    }

    fn load_svg(&self, req: Request, gen: u64) {
        self.show_loading("Cargando imagen…");
        let max = preview_max_dim(&self.window);
        let dir = self.make_temp_dir(gen);
        let out_png = dir.join("image.png");
        let uri = req.uri.clone();
        let dir_worker = dir.clone();
        let out_worker = out_png.clone();
        let preview_worker = self.inner_handle();
        crate::run_bg(
            move || svg_to_png(&uri, &dir_worker, &out_worker, max),
            move |res| {
                if !preview_worker.is_current(gen) {
                    let _ = std::fs::remove_file(&out_png);
                    return;
                }
                match res {
                    Ok(()) => {
                        let preview_pb = preview_worker.clone();
                        let png_c = out_png.clone();
                        let cancel = gio::Cancellable::new();
                        preview_worker.state.borrow_mut().cancel = Some(cancel.clone());
                        load_pixbuf_async(gio::File::for_path(&out_png), max, cancel, move |res| {
                            let _ = std::fs::remove_file(&png_c);
                            if !preview_pb.is_current(gen) {
                                return;
                            }
                            match res {
                                Ok(pb) => {
                                    preview_pb.image.set_pixbuf(Some(&pb));
                                    preview_pb.set_page("image");
                                }
                                Err(e) => preview_pb
                                    .fail(gen, &format!("No se pudo mostrar la imagen:\n{e}")),
                            }
                        });
                    }
                    Err(e) => preview_worker.fail(gen, &e),
                }
            },
        );
    }

    fn load_pdf(&self, req: Request, gen: u64, convert_office: bool) {
        self.show_loading(if convert_office {
            "Convirtiendo documento…"
        } else {
            "Cargando PDF…"
        });
        let dir = self.make_temp_dir(gen);
        let uri = req.uri.clone();
        let ext_hint = office_ext(&req.name, &req.content_type);
        let preview = self.inner_handle();
        crate::run_bg(
            move || prepare_pdf(&uri, &dir, convert_office, &ext_hint),
            move |res| {
                if !preview.is_current(gen) {
                    return;
                }
                match res {
                    Ok((pdf_path, pages)) => preview.enter_pdf(gen, pdf_path, pages),
                    Err(e) => preview.fail(gen, &e),
                }
            },
        );
    }

    fn enter_pdf(&self, gen: u64, pdf_path: PathBuf, pages: usize) {
        {
            let mut st = self.state.borrow_mut();
            if st.gen != gen {
                return;
            }
            st.kind = Kind::Pdf;
            st.pdf = Some(PdfState {
                pdf_path,
                pages,
                page: 0,
            });
        }
        self.render_pdf_page(gen, 0);
    }

    fn pdf_step(&self, delta: isize) {
        let (gen, target) = {
            let st = self.state.borrow();
            if st.kind != Kind::Pdf {
                return;
            }
            let Some(pdf) = st.pdf.as_ref() else {
                return;
            };
            let next = pdf.page as isize + delta;
            if next < 0 || next as usize >= pdf.pages {
                return;
            }
            (st.gen, next as usize)
        };
        self.render_pdf_page(gen, target);
    }

    fn render_pdf_page(&self, gen: u64, page_index: usize) {
        let (pdf_path, pages, dir, page_gen) = {
            let mut st = self.state.borrow_mut();
            if st.gen != gen {
                return;
            }
            st.page_gen = st.page_gen.wrapping_add(1);
            let page_gen = st.page_gen;
            let (pdf_path, pages) = {
                let Some(pdf) = st.pdf.as_mut() else {
                    return;
                };
                if page_index >= pdf.pages {
                    return;
                }
                pdf.page = page_index;
                (pdf.pdf_path.clone(), pdf.pages)
            };
            let Some(dir) = st.temp_dir.clone() else {
                return;
            };
            (pdf_path, pages, dir, page_gen)
        };

        self.pdf_label
            .set_text(&format!("Página {} de {pages}", page_index + 1));
        self.pdf_prev.set_sensitive(page_index > 0);
        self.pdf_next.set_sensitive(page_index + 1 < pages);

        let prefix = dir.join(format!("page-{gen}-{page_gen}"));
        let png = prefix.with_extension("png");
        let max = preview_max_dim(&self.window);
        let page_num = page_index + 1;
        let preview = self.inner_handle();
        let pdf_worker = pdf_path.clone();
        let prefix_worker = prefix.clone();
        let png_worker = png.clone();
        crate::run_bg(
            move || render_pdf_page_to_png(&pdf_worker, page_num, max, &prefix_worker),
            move |res| {
                if !preview.is_current_page(gen, page_gen) {
                    let _ = std::fs::remove_file(&png_worker);
                    return;
                }
                match res {
                    Ok(()) => {
                        let preview_pb = preview.clone();
                        let png_c = png_worker.clone();
                        let cancel = gio::Cancellable::new();
                        load_pixbuf_async(
                            gio::File::for_path(&png_worker),
                            max,
                            cancel,
                            move |res| {
                                let _ = std::fs::remove_file(&png_c);
                                if !preview_pb.is_current_page(gen, page_gen) {
                                    return;
                                }
                                match res {
                                    Ok(pb) => {
                                        preview_pb.pdf_picture.set_pixbuf(Some(&pb));
                                        preview_pb.set_page("pdf");
                                    }
                                    Err(e) => preview_pb
                                        .fail(gen, &format!("No se pudo mostrar la página:\n{e}")),
                                }
                            },
                        );
                    }
                    Err(e) => preview.fail(gen, &e),
                }
            },
        );
    }

    fn load_text(&self, req: Request, gen: u64) {
        self.show_loading("Cargando texto…");
        let uri = req.uri.clone();
        let preview = self.inner_handle();
        crate::run_bg(
            move || read_text_limited(&uri),
            move |res| {
                if !preview.is_current(gen) {
                    return;
                }
                match res {
                    Ok((text, truncated)) => {
                        let mut body = text;
                        if truncated {
                            body.push_str("\n\n… (vista previa truncada)");
                        }
                        preview.text_view.buffer().set_text(&body);
                        preview.text_scroll.vadjustment().set_value(0.0);
                        preview.set_page("text");
                    }
                    Err(e) => preview.fail(gen, &e),
                }
            },
        );
    }

    fn inner_handle(&self) -> Rc<PreviewInner> {
        self.self_ref
            .borrow()
            .as_ref()
            .and_then(|w| w.upgrade())
            .expect("vista previa viva")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_type_and_extension() {
        assert_eq!(detect_kind("image/png", "foto.png"), Kind::Image);
        assert_eq!(detect_kind("image/svg+xml", "logo.svg"), Kind::Svg);
        assert_eq!(detect_kind("application/pdf", "doc.pdf"), Kind::Pdf);
        assert_eq!(
            detect_kind(
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "carta.docx"
            ),
            Kind::Office
        );
        assert_eq!(detect_kind("text/plain", "notas.txt"), Kind::Text);
        assert_eq!(
            detect_kind("application/octet-stream", "binario"),
            Kind::None
        );
    }

    #[test]
    fn pdf_page_count_parsing() {
        let info = "Title: x\nPages:          12\nEncrypted: no\n";
        assert_eq!(parse_pdf_pages(info), Some(12));
        assert_eq!(parse_pdf_pages("nada"), None);
    }

    #[test]
    fn office_extension_hints() {
        assert_eq!(
            office_ext("informe.odt", "application/vnd.oasis.opendocument.text"),
            "odt"
        );
        assert_eq!(
            office_ext(
                "x",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            ),
            "xlsx"
        );
    }
}
