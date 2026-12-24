use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use anyhow::{Context, Result, anyhow};
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

const ATTRS: &str = "standard::name,standard::type,standard::size,\
    standard::content-type,standard::is-hidden,standard::icon,standard::symlink-target,\
    time::modified,unix::mode,unix::uid";

pub struct Entry {
    pub name: String,
    pub file: gio::File,
    pub is_dir: bool,
    pub hidden: bool,
    pub is_image: bool,
    pub content_type: String,
    pub size: i64,
    pub modified: i64,
    pub perms: String,
    pub icon: Option<gio::Icon>,
}

fn is_image_type(content_type: &str, name: &str) -> bool {
    if content_type.starts_with("image/") {
        return true;
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "tif"
            | "tiff"
            | "svg"
            | "avif"
            | "heic"
            | "heif"
            | "ico"
            | "jxl"
    )
}

fn entry_from_info(enumerator: &gio::FileEnumerator, info: &gio::FileInfo) -> Entry {
    let name = info.name().to_string_lossy().into_owned();
    let ftype = info.file_type();
    let is_dir = matches!(ftype, gio::FileType::Directory | gio::FileType::Mountable);
    let file = enumerator.child(info);
    let display_name = if ftype == gio::FileType::SymbolicLink {
        match info.symlink_target() {
            Some(t) => format!("{} \u{2192} {}", name, t.to_string_lossy()),
            None => name.clone(),
        }
    } else {
        name.clone()
    };
    let modified = info
        .modification_date_time()
        .map(|d| d.to_unix())
        .unwrap_or(0);
    let perms = if info.has_attribute("unix::mode") {
        mode_string(info.attribute_uint32("unix::mode"))
    } else {
        String::from("?????????")
    };
    let content_type = info
        .content_type()
        .map(|c| c.to_string())
        .unwrap_or_default();
    let is_image = !is_dir && is_image_type(&content_type, &name);
    Entry {
        name: display_name,
        file,
        is_dir,
        hidden: info.is_hidden() || name.starts_with('.'),
        is_image,
        content_type,
        size: info.size(),
        modified,
        perms,
        icon: info.icon(),
    }
}

type ListDone = Rc<RefCell<Option<Box<dyn FnOnce(Result<Vec<Entry>, String>)>>>>;

fn list_finish(cb: ListDone, res: Result<Vec<Entry>, String>) {
    if let Some(f) = cb.borrow_mut().take() {
        f(res);
    }
}

fn list_collect(
    enumerator: gio::FileEnumerator,
    acc: Vec<Entry>,
    cancellable: gio::Cancellable,
    cb: ListDone,
) {
    if cancellable.is_cancelled() {
        list_finish(cb, Err("cancelado".into()));
        return;
    }
    let en = enumerator.clone();
    let cancel_c = cancellable.clone();
    enumerator.next_files_async(
        200,
        glib::Priority::DEFAULT,
        Some(&cancellable),
        move |res| match res {
            Ok(infos) if !infos.is_empty() => {
                let mut acc = acc;
                for info in &infos {
                    acc.push(entry_from_info(&en, info));
                }
                list_collect(en, acc, cancel_c, cb);
            }
            Ok(_) => list_finish(cb, Ok(acc)),
            Err(e) => list_finish(cb, Err(format!("{e}"))),
        },
    );
}

pub fn list_dir_async<F>(dir: &gio::File, cancellable: &gio::Cancellable, callback: F)
where
    F: FnOnce(Result<Vec<Entry>, String>) + 'static,
{
    let cb: ListDone = Rc::new(RefCell::new(Some(Box::new(callback))));
    let cancel = cancellable.clone();
    let cancel_cb = cancellable.clone();
    dir.enumerate_children_async(
        ATTRS,
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
        Some(&cancel),
        move |res| match res {
            Ok(enumerator) => list_collect(enumerator, Vec::new(), cancel_cb, cb),
            Err(e) => list_finish(cb, Err(format!("{e}"))),
        },
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    Overwrite,
    Skip,
    Rename,
}

fn mode_string(mode: u32) -> String {
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    bits.iter()
        .map(|(b, c)| if mode & b != 0 { *c } else { '-' })
        .collect()
}

pub fn human_size(bytes: i64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} {}", bytes, U[i])
    } else {
        format!("{:.1} {}", v, U[i])
    }
}

pub fn human_time(ts: i64) -> String {
    if ts <= 0 {
        return String::from("\u{2014}");
    }
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| {
            let local: chrono::DateTime<chrono::Local> = chrono::DateTime::from(d);
            local.format("%d/%m/%Y %H:%M").to_string()
        })
        .unwrap_or_default()
}

pub fn trash_files(files: &[gio::File]) -> Vec<(gio::File, String)> {
    let mut failed = Vec::new();
    for f in files {
        if let Err(e) = f.trash(None::<&gio::Cancellable>) {
            failed.push((f.clone(), e.to_string()));
        }
    }
    failed
}

fn delete_gio_recursive(file: &gio::File) -> Result<(), String> {
    let info = file
        .query_info(
            "standard::type",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            None::<&gio::Cancellable>,
        )
        .map_err(|e| e.to_string())?;
    if info.file_type() == gio::FileType::Directory {
        let enumerator = file
            .enumerate_children(
                "standard::name",
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                None::<&gio::Cancellable>,
            )
            .map_err(|e| e.to_string())?;
        while let Some(child) = enumerator
            .next_file(None::<&gio::Cancellable>)
            .map_err(|e| e.to_string())?
        {
            delete_gio_recursive(&enumerator.child(&child))?;
        }
    }
    file.delete(None::<&gio::Cancellable>)
        .map_err(|e| e.to_string())
}

pub fn delete_files(files: &[gio::File]) -> Vec<(gio::File, String)> {
    let mut failed = Vec::new();
    for f in files {
        if let Err(e) = delete_gio_recursive(f) {
            failed.push((f.clone(), e.to_string()));
        }
    }
    failed
}

fn uri_under(child: &gio::File, ancestor: &gio::File) -> bool {
    let c = child.uri();
    let a = ancestor.uri();
    let c = c.trim_end_matches('/');
    let a = a.trim_end_matches('/');
    c == a || c.starts_with(&format!("{a}/"))
}

fn unique_name(parent: &gio::File, name: &str) -> String {
    let p = Path::new(name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    let ext = p.extension().map(|s| s.to_string_lossy().into_owned());
    for i in 1..100_000 {
        let candidate = match &ext {
            Some(ext) => format!("{stem} ({i}).{ext}"),
            None => format!("{stem} ({i})"),
        };
        if !parent
            .child(&candidate)
            .query_exists(None::<&gio::Cancellable>)
        {
            return candidate;
        }
    }
    name.to_string()
}

fn file_is_dir(file: &gio::File) -> Option<bool> {
    file.query_info(
        "standard::type",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        None::<&gio::Cancellable>,
    )
    .ok()
    .map(|i| i.file_type() == gio::FileType::Directory)
}

fn copy_recursive(
    src: &gio::File,
    dst: &gio::File,
    policy: ConflictPolicy,
) -> Result<(), String> {
    let info = src
        .query_info(
            "standard::type",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            None::<&gio::Cancellable>,
        )
        .map_err(|e| e.to_string())?;
    if info.file_type() == gio::FileType::Directory {
        if dst.query_exists(None::<&gio::Cancellable>) {
            if file_is_dir(dst) == Some(false) {
                delete_gio_recursive(dst)?;
                dst.make_directory(None::<&gio::Cancellable>)
                    .map_err(|e| e.to_string())?;
            }
        } else {
            dst.make_directory(None::<&gio::Cancellable>)
                .map_err(|e| e.to_string())?;
        }
        let enumerator = src
            .enumerate_children(
                "standard::name,standard::type",
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                None::<&gio::Cancellable>,
            )
            .map_err(|e| e.to_string())?;
        while let Some(child) = enumerator
            .next_file(None::<&gio::Cancellable>)
            .map_err(|e| e.to_string())?
        {
            let name = child.name().to_string_lossy().into_owned();
            let child_src = enumerator.child(&child);
            let mut child_dst = dst.child(&name);
            if child_dst.query_exists(None::<&gio::Cancellable>) {
                match policy {
                    ConflictPolicy::Skip => continue,
                    ConflictPolicy::Rename => {
                        let nn = unique_name(dst, &name);
                        child_dst = dst.child(&nn);
                    }
                    ConflictPolicy::Overwrite => {}
                }
            }
            copy_recursive(&child_src, &child_dst, policy)?;
        }
    } else {
        if dst.query_exists(None::<&gio::Cancellable>) && file_is_dir(dst) == Some(true) {
            delete_gio_recursive(dst)?;
        }
        let flags = gio::FileCopyFlags::OVERWRITE | gio::FileCopyFlags::NOFOLLOW_SYMLINKS;
        src.copy(
            dst,
            flags,
            None::<&gio::Cancellable>,
            None,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn resolve_dest(
    dest_dir: &gio::File,
    name: &str,
    policy: ConflictPolicy,
    overwrite_deletes: bool,
) -> Result<Option<gio::File>, String> {
    let mut dst = dest_dir.child(name);
    if !dst.query_exists(None::<&gio::Cancellable>) {
        return Ok(Some(dst));
    }
    match policy {
        ConflictPolicy::Skip => Ok(None),
        ConflictPolicy::Overwrite => {
            if overwrite_deletes {
                delete_gio_recursive(&dst)?;
            }
            Ok(Some(dst))
        }
        ConflictPolicy::Rename => {
            let nn = unique_name(dest_dir, name);
            dst = dest_dir.child(&nn);
            Ok(Some(dst))
        }
    }
}

pub fn copy_entry(
    src: &gio::File,
    dest_dir: &gio::File,
    policy: ConflictPolicy,
) -> Result<(), String> {
    let name = src
        .basename()
        .ok_or_else(|| "nombre de origen inválido".to_string())?
        .to_string_lossy()
        .into_owned();
    if file_is_dir(src) == Some(true) && uri_under(dest_dir, src) {
        return Err("No se puede copiar una carpeta dentro de sí misma.".into());
    }
    let direct = dest_dir.child(&name);
    if direct.uri() == src.uri() {
        match policy {
            ConflictPolicy::Skip => return Ok(()),
            ConflictPolicy::Overwrite => {
                return Err("El origen y el destino son el mismo archivo.".into())
            }
            ConflictPolicy::Rename => {}
        }
    }
    let dst = match resolve_dest(dest_dir, &name, policy, false)? {
        Some(d) => d,
        None => return Ok(()),
    };
    if dst.uri() == src.uri() {
        return Err("El origen y el destino son el mismo archivo.".into());
    }
    copy_recursive(src, &dst, policy)
}

pub fn move_entry(
    src: &gio::File,
    dest_dir: &gio::File,
    policy: ConflictPolicy,
) -> Result<(), String> {
    let name = src
        .basename()
        .ok_or_else(|| "nombre de origen inválido".to_string())?
        .to_string_lossy()
        .into_owned();
    if file_is_dir(src) == Some(true) && uri_under(dest_dir, src) {
        return Err("No se puede mover una carpeta dentro de sí misma.".into());
    }
    let direct = dest_dir.child(&name);
    if direct.uri() == src.uri() && policy != ConflictPolicy::Rename {
        return Ok(());
    }
    let dst = match resolve_dest(dest_dir, &name, policy, true)? {
        Some(d) => d,
        None => return Ok(()),
    };
    if dst.uri() == src.uri() {
        return Ok(());
    }
    match src.move_(
        &dst,
        gio::FileCopyFlags::NONE,
        None::<&gio::Cancellable>,
        None,
    ) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_recursive(src, &dst, ConflictPolicy::Overwrite)?;
            delete_gio_recursive(src)
        }
    }
}

pub fn rename_file(file: &gio::File, new_name: &str) -> Result<(), String> {
    file.set_display_name(new_name, None::<&gio::Cancellable>)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn delete_permanent(paths: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let mut failed = Vec::new();
    for p in paths {
        let r = match std::fs::symlink_metadata(p) {
            Ok(m) if m.file_type().is_symlink() || m.is_file() => std::fs::remove_file(p),
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
            Ok(_) => std::fs::remove_file(p),
            Err(e) => Err(e),
        };
        if let Err(e) = r {
            failed.push((p.clone(), e.to_string()));
        }
    }
    failed
}

pub fn is_permission_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("permission denied")
        || m.contains("permiso denegado")
        || m.contains("not permitted")
        || m.contains("operation not permitted")
        || m.contains("access denied")
}

fn exe_path() -> Result<PathBuf> {
    std::env::current_exe().context("no se pudo obtener la ruta del ejecutable")
}

fn call_helper(op: &str, args: &[String]) -> Result<()> {
    let conn = gio::bus_get_sync(gio::BusType::System, None::<&gio::Cancellable>)
        .context("no se pudo conectar al bus del sistema")?;
    let params = (op.to_string(), args.to_vec()).to_variant();
    let reply = conn
        .call_sync(
            Some("org.nanuk.Files.Helper"),
            "/org/nanuk/Files/Helper",
            "org.nanuk.Files.Helper",
            "Exec",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            600_000,
            None::<&gio::Cancellable>,
        )
        .context("no se pudo contactar con el servicio de administración")?;
    let (ok, msg): (bool, String) = reply
        .get()
        .unwrap_or((false, "respuesta inválida del servicio".into()));
    if ok {
        Ok(())
    } else {
        Err(anyhow!(msg))
    }
}

fn service_unavailable(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("serviceunknown")
        || m.contains("namehasnoowner")
        || m.contains("not activatable")
        || m.contains("no such name")
        || m.contains("error spawning")
}

pub fn run_as_admin(op: &str, args: &[String]) -> Result<()> {
    match call_helper(op, args) {
        Ok(()) => Ok(()),
        Err(e) if service_unavailable(&format!("{e:#}")) => {
            let exe = exe_path()?;
            let status = Command::new("pkexec")
                .arg(&exe)
                .arg("--priv-op")
                .arg(op)
                .arg("--")
                .args(args)
                .status()
                .context("no se pudo ejecutar el servicio de administración ni pkexec (¿polkit instalado?)")?;
            if status.success() {
                Ok(())
            } else {
                Err(anyhow!(
                    "la operación como administrador fue cancelada o falló (código {})",
                    status.code().unwrap_or(-1)
                ))
            }
        }
        Err(e) => Err(e),
    }
}

pub fn open_file(file: &gio::File) -> Result<()> {
    gio::AppInfo::launch_default_for_uri(&file.uri(), None::<&gio::AppLaunchContext>)
        .context("no hay aplicación predeterminada para abrirlo")?;
    Ok(())
}

pub fn open_terminal_here(dir: &Path) -> Result<()> {
    let candidates: &[&[&str]] = &[
        &["xdg-terminal-exec"],
        &["gnome-terminal"],
        &["kgx"],
        &["alacritty"],
        &["kitty"],
        &["foot"],
    ];
    for c in candidates {
        if Command::new(c[0]).arg("--version").output().is_ok() {
            Command::new(c[0])
                .current_dir(dir)
                .spawn()
                .with_context(|| format!("no se pudo abrir {}", c[0]))?;
            return Ok(());
        }
    }
    Err(anyhow!("no se encontró ninguna terminal instalada"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_formatting() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn mode_strings() {
        assert_eq!(mode_string(0o755), "rwxr-xr-x");
        assert_eq!(mode_string(0o644), "rw-r--r--");
    }

    #[test]
    fn permission_detection() {
        assert!(is_permission_error("Permission denied"));
        assert!(is_permission_error("GIO: operation not permitted"));
        assert!(!is_permission_error("No such file"));
    }
}
