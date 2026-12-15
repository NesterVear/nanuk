use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use gtk::gio;
use gtk::prelude::*;

const ATTRS: &str = "standard::name,standard::type,standard::size,\
    standard::is-hidden,standard::icon,standard::symlink-target,\
    time::modified,unix::mode,unix::uid";

pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub hidden: bool,
    pub size: i64,
    pub modified: i64,
    pub perms: String,
    pub icon: Option<gio::Icon>,
}

pub fn list_dir(dir: &Path) -> Result<Vec<Entry>> {
    let gdir = gio::File::for_path(dir);
    let enumerator = gdir
        .enumerate_children(ATTRS, gio::FileQueryInfoFlags::NONE, None::<&gio::Cancellable>)
        .with_context(|| format!("no se pudo leer {}", dir.display()))?;

    let mut out = Vec::new();
    while let Some(info) = enumerator
        .next_file(None::<&gio::Cancellable>)
        .context("error enumerando archivos")?
    {
        let name = info.name().to_string_lossy().into_owned();
        let ftype = info.file_type();
        let is_dir = ftype == gio::FileType::Directory;
        let path = dir.join(&name);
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
        out.push(Entry {
            name: display_name,
            path,
            is_dir,
            hidden: info.is_hidden() || name.starts_with('.'),
            size: info.size(),
            modified,
            perms,
            icon: info.icon(),
        });
    }
    Ok(out)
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

pub fn trash_paths(paths: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let mut failed = Vec::new();
    for p in paths {
        if let Err(e) = gio::File::for_path(p).trash(None::<&gio::Cancellable>) {
            failed.push((p.clone(), e.to_string()));
        }
    }
    failed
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
}

fn exe_path() -> Result<PathBuf> {
    std::env::current_exe().context("no se pudo obtener la ruta del ejecutable")
}

pub fn run_as_admin(op: &str, args: &[String]) -> Result<()> {
    let exe = exe_path()?;
    let status = Command::new("pkexec")
        .arg(&exe)
        .arg("--priv-op")
        .arg(op)
        .arg("--")
        .args(args)
        .status()
        .context("no se pudo ejecutar pkexec (¿polkit instalado?)")?;
    if status.success() {
        Ok(())
    } else {
        Err(anyhow!(
            "la operación como administrador fue cancelada o falló (código {})",
            status.code().unwrap_or(-1)
        ))
    }
}

pub fn open_with_default(path: &Path) -> Result<()> {
    let uri = format!("file://{}", path.display());
    gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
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
