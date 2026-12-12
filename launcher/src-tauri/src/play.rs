// SPDX-License-Identifier: GPL-3.0-or-later
//! Starts fefw.exe in the run folder, watches it, and reports how it ended. On Linux fefw.exe (a Windows program) runs through a
//! runner: the launcher's `runner` setting, else Steam's own Proton, else umu-run, else wine.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter, Manager};

/// Files the launcher may open for the player, by name, inside the run folder (the runtime writes the reports next to the log).
pub const REPORT_FILES: [&str; 4] = ["fefw_crash.txt", "fefw_freeze.txt", "fefw_fatal.txt", "fefw.log"];

#[derive(Serialize, Clone, Default)]
pub struct ReportFile {
    pub name: String,
    /// written since this run started
    pub fresh: bool,
}

#[derive(Serialize, Clone)]
pub struct Status {
    /// "idle", "running" or "exited"
    pub state: String,
    pub code: Option<i32>,
    pub crashed: bool,
    pub files: Vec<ReportFile>,
    pub message: String,
}

impl Default for Status {
    fn default() -> Self {
        Status { state: "idle".into(), code: None, crashed: false, files: vec![], message: String::new() }
    }
}

#[derive(Default)]
pub struct PlayState(pub Mutex<Status>);

fn set_status(app: &AppHandle, s: Status) {
    *app.state::<PlayState>().0.lock().unwrap() = s.clone();
    let _ = app.emit("game-status", s);
}

pub(crate) fn report_files(dir: &Path, started: SystemTime) -> Vec<ReportFile> {
    REPORT_FILES
        .iter()
        .filter_map(|n| {
            let md = std::fs::metadata(dir.join(n)).ok()?;
            let fresh = md.modified().map(|m| m + Duration::from_secs(2) >= started).unwrap_or(false);
            Some(ReportFile { name: n.to_string(), fresh })
        })
        .collect()
}

/// The command that starts fefw.exe: the program and its arguments before the exe. On Windows nothing (the exe itself). On Linux
/// `custom` (the runner setting, split into words like a shell does, so `"/path/Proton - Experimental/proton" run` works), else
/// Steam's Proton (in the Steam Linux Runtime, as Steam starts a game), else umu-run, else wine.
pub fn runner(custom: &str) -> Result<Vec<String>, String> {
    if cfg!(windows) {
        return Ok(vec![]);
    }
    let words = words(custom);
    if !words.is_empty() {
        return Ok(words);
    }
    if let Some(w) = steam_proton() {
        return Ok(w);
    }
    for r in ["umu-run", "wine"] {
        if on_path(r) {
            let prefix = wine_prefix(|k| std::env::var_os(k)).map(|p| format!("WINEPREFIX={}", p.to_string_lossy()));
            return Ok(prefix.into_iter().chain([r.to_string()]).collect());
        }
    }
    Err("fefw.exe is a Windows program: on Linux it runs through Proton or Wine. Install Steam and its Proton (Library, Tools, Proton Experimental), umu-launcher (umu-run) or \
         Wine, or set the runner in Settings."
        .into())
}

/// RecompLauncher's data folder for this game (`RECOMPLAUNCHER_DATA`, which it sets for its setup step): the Wine prefix goes
/// there, so nothing is written outside the game's folders. None when not run by it.
fn launcher_data(var: &impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    var("RECOMPLAUNCHER_DATA").map(PathBuf::from).filter(|p| p.is_absolute())
}

/// The prefix for Steam's Proton (STEAM_COMPAT_DATA_PATH): `<RECOMPLAUNCHER_DATA>/proton` under RecompLauncher, else
/// ~/.local/share/fefw-recomp/proton.
fn proton_prefix(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(d) = launcher_data(&var) {
        return Some(d.join("proton"));
    }
    let xdg = var("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let data = xdg.or_else(|| var("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(data.join("fefw-recomp/proton"))
}

/// The WINEPREFIX for umu-run and wine: `<RECOMPLAUNCHER_DATA>/wine` under RecompLauncher (unless WINEPREFIX is set), else None
/// (their own default prefix, as before).
fn wine_prefix(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if var("WINEPREFIX").is_some_and(|p| !p.is_empty()) {
        return None;
    }
    launcher_data(&var).map(|d| d.join("wine"))
}

/// The values of `"key" "value"` lines in a Valve KeyValues file (libraryfolders.vdf, toolmanifest.vdf, appmanifest_*.acf).
fn vdf_values(text: &str, key: &str) -> Vec<String> {
    let quoted = format!("\"{key}\"");
    text.lines()
        .filter_map(|l| l.trim().strip_prefix(quoted.as_str()))
        .filter_map(|rest| rest.trim().strip_prefix('"').and_then(|v| v.strip_suffix('"')))
        .map(|v| v.replace("\\\\", "\\"))
        .collect()
}

/// (Steam root, its library folders) from libraryfolders.vdf. None without Steam.
pub(crate) fn steam_libraries() -> Option<(PathBuf, Vec<PathBuf>)> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    for r in [".local/share/Steam", ".steam/steam", ".steam/root", ".var/app/com.valvesoftware.Steam/.local/share/Steam"] {
        let Ok(root) = std::fs::canonicalize(home.join(r)) else { continue };
        let Ok(text) = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")) else { continue };
        let mut libs: Vec<PathBuf> = Vec::new();
        for lib in std::iter::once(root.clone()).chain(vdf_values(&text, "path").into_iter().map(PathBuf::from)) {
            let Ok(lib) = std::fs::canonicalize(lib) else { continue };
            if lib.join("steamapps").is_dir() && !libs.contains(&lib) {
                libs.push(lib);
            }
        }
        return Some((root, libs));
    }
    None
}

/// Proton Experimental, else the newest "Proton N.N" Steam installed. `PROTON_DIR` (a folder with `proton`) overrides it.
fn pick_proton(libs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PROTON_DIR").map(PathBuf::from) {
        return p.join("proton").is_file().then_some(p);
    }
    let rank = |name: &str| -> (u8, Vec<u32>) {
        if name.contains("Experimental") {
            return (2, vec![]);
        }
        let nums: Vec<u32> = name.split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse().ok()).collect();
        (u8::from(!nums.is_empty()), nums)
    };
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for lib in libs {
        let Ok(rd) = std::fs::read_dir(lib.join("steamapps/common")) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("Proton") && e.path().join("proton").is_file() {
                found.push((name, e.path()));
            }
        }
    }
    found.into_iter().max_by_key(|(n, _)| rank(n)).map(|(_, p)| p)
}

/// Steam's Proton as runner words: the Steam Linux Runtime's entry point around it when its toolmanifest.vdf asks for one (as Steam
/// starts a game), and STEAM_COMPAT_* set. The prefix is ~/.local/share/fefw-recomp/proton (`proton_prefix`).
fn steam_proton() -> Option<Vec<String>> {
    let (root, libs) = steam_libraries()?;
    let pdir = pick_proton(&libs)?;
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let data = proton_prefix(|k| std::env::var_os(k))?;
    std::fs::create_dir_all(&data).ok()?;
    let mut w = vec![format!("STEAM_COMPAT_DATA_PATH={}", s(&data)), format!("STEAM_COMPAT_CLIENT_INSTALL_PATH={}", s(&root))];
    let manifest = std::fs::read_to_string(pdir.join("toolmanifest.vdf")).unwrap_or_default();
    if let Some(appid) = vdf_values(&manifest, "require_tool_appid").first() {
        for lib in &libs {
            let acf = std::fs::read_to_string(lib.join(format!("steamapps/appmanifest_{appid}.acf"))).unwrap_or_default();
            let Some(dir) = vdf_values(&acf, "installdir").into_iter().next() else { continue };
            let entry = lib.join("steamapps/common").join(&dir).join("_v2-entry-point");
            if entry.is_file() {
                w.extend([s(&entry), "--verb=waitforexitandrun".into(), "--".into()]);
                break;
            }
        }
    }
    w.extend([s(&pdir.join("proton")), "waitforexitandrun".into()]);
    Some(w)
}

/// Shell-like words: spaces separate them, "..." and '...' group them, a backslash outside quotes takes the next character as is
/// (inside "..." only before " \\ $ `, as in a shell).
fn words(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut any) = (Vec::new(), String::new(), false);
    let mut quote: Option<char> = None;
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => cur.push(c),
            (q, '\\') => {
                match it.next() {
                    Some(n) if q.is_none() || matches!(n, '"' | '\\' | '$' | '`') => cur.push(n),
                    Some(n) => {
                        cur.push('\\');
                        cur.push(n);
                    }
                    None => cur.push('\\'),
                }
                any = true;
            }
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Whether the runner is umu-run, also behind `env [-u NAME] VAR=...`.
fn is_umu(runner: &[String]) -> bool {
    let mut it = runner.iter();
    let mut in_env = false;
    while let Some(w) = it.next() {
        if !in_env && w == "env" {
            in_env = true;
        } else if in_env && (w == "-u" || w == "--unset") {
            it.next(); // the name it unsets
        } else if !(in_env && w.starts_with('-')) && !w.contains('=') {
            return Path::new(w).file_name().is_some_and(|n| n == "umu-run");
        }
    }
    false
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// Builds the Command that starts `exe` in `game_dir` through `runner` (the words from `runner()`), with the environment a Linux
/// runner needs: AppImage cleanup (`host_env`), leading `NAME=value` assignments from `runner`, `extra_env`, `STEAM_COMPAT_MOUNTS`
/// for folders outside Steam's container, and `GAMEID=0` for `umu-run`.
pub fn exe_command(exe: &Path, game_dir: &Path, runner: &[String], extra_env: &[(String, String)]) -> Command {
    // leading NAME=value words are environment variables, as in a shell (there is none in between here)
    let n = runner.iter().take_while(|w| w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && !k.contains('/'))).count();
    let (assign, words) = runner.split_at(n);
    let mut cmd = match words.split_first() {
        None => Command::new(exe),
        Some((prog, args)) => {
            let mut c = Command::new(prog);
            c.args(args).arg(exe);
            c
        }
    };
    crate::setup::host_env(&mut cmd);
    cmd.envs(assign.iter().filter_map(|w| w.split_once('=')));
    cmd.envs(extra_env.iter().map(|(k, v)| (k, v)));
    // Steam's Proton (and umu-run) run in a container that does not see a dump outside the home folder, /mnt and /media (#142)
    if !cfg!(windows) && std::env::var_os("STEAM_COMPAT_MOUNTS").is_none() && !assign.iter().any(|w| w.starts_with("STEAM_COMPAT_MOUNTS=")) {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        // and the folder of a file a Vulkan layer is pointed at (LSFG-VK's lsfg-vk.dll, in a Steam library that may be on another drive)
        let mut dirs = ini_dirs(game_dir);
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
        }
        dirs.extend(extra_env.iter().filter(|(k, _)| k == "LSFGVK_DLL_PATH").filter_map(|(_, v)| Path::new(v).parent().map(Path::to_path_buf)));
        if let Some(m) = container_mounts(&dirs, home.as_deref()) {
            cmd.env("STEAM_COMPAT_MOUNTS", m);
        }
    }
    // umu-run wants a game id (it picks protonfixes for known games from it); "0" is the generic one its README uses
    if is_umu(runner) && std::env::var_os("GAMEID").is_none() && !assign.iter().any(|w| w.starts_with("GAMEID=")) {
        cmd.env("GAMEID", "0");
    }
    // fefw.exe reads fefw.ini from its working directory: every path comes from there
    cmd.current_dir(game_dir);
    cmd
}

fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn files_equal(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    if ma.len() != mb.len() {
        return false;
    }
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else {
        return false;
    };
    let mut ba = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let Ok(na) = fa.read(&mut ba) else { return false };
        if na == 0 {
            return true;
        }
        if fb.read_exact(&mut bb[..na]).is_err() || ba[..na] != bb[..na] {
            return false;
        }
    }
}

fn sync_file(src: &Path, dst: &Path) -> Result<(), String> {
    if files_equal(src, dst) {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", crate::dump::fwd(parent)))?;
    }
    let name = dst.file_name().and_then(|n| n.to_str()).unwrap_or("runtime");
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dst.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    std::fs::copy(src, &tmp).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot copy {} to {}: {e}", crate::dump::fwd(src), crate::dump::fwd(dst))
    })?;
    crate::update::rename_retry(&tmp, dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot update {} (is the game still running?): {e}", crate::dump::fwd(dst))
    })
}

/// Copies the release package's runtime files (`fefw_rt.dll`, `renhdrum.dll`, any `astcdec-*-shared.dll`, and
/// `fonts/DejaVuSans.ttf`) from `install_dir` into `game_dir` when they are separate folders, so `fefw.exe` in a custom
/// Run folder never runs with a missing or stale `fefw_rt.dll` after an update or zip extraction.
pub fn sync_runtime_files(install_dir: &Path, game_dir: &Path) -> Result<(), String> {
    if same_dir(install_dir, game_dir) {
        return Ok(());
    }
    let rt_src = install_dir.join("fefw_rt.dll");
    if !rt_src.is_file() {
        return Err(format!("fefw_rt.dll was not found in {}. Extract the release package again.", crate::dump::fwd(install_dir)));
    }
    sync_file(&rt_src, &game_dir.join("fefw_rt.dll"))?;

    let renhdrum = install_dir.join("renhdrum.dll");
    if renhdrum.is_file() {
        sync_file(&renhdrum, &game_dir.join("renhdrum.dll"))?;
    }

    if let Ok(rd) = std::fs::read_dir(install_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let Some(name) = e.file_name().into_string().ok() else { continue };
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("astcdec-") && lower.ends_with("-shared.dll") {
                sync_file(&p, &game_dir.join(&name))?;
            }
        }
    }

    let font = install_dir.join("fonts").join("DejaVuSans.ttf");
    if font.is_file() {
        sync_file(&font, &game_dir.join("fonts").join("DejaVuSans.ttf"))?;
    }
    Ok(())
}

fn check_runtime_dll(exe: &Path, is_package: bool) -> Result<(), String> {
    if !is_package {
        return Ok(());
    }
    if let Some(rt) = exe.parent().map(|d| d.join("fefw_rt.dll")) {
        if !rt.is_file() {
            return Err(format!("fefw_rt.dll was not found at {}. Run Set up again.", crate::dump::fwd(&rt)));
        }
    }
    Ok(())
}

/// `launcher_dir`: the folder the package's upscalers/ is in (the AppImage's folder, not its mount). `lock`: the install's, held
/// until the game's process has been started. `pad_volume`: Linux, raise a DualSense's volume while the game runs, keeping what
/// to put back in this file.
#[allow(clippy::too_many_arguments)]
pub fn start(
    app: &AppHandle,
    exe: &Path,
    game_dir: &Path,
    launcher_dir: &Path,
    minimize: bool,
    runner_setting: &str,
    extra_env: Vec<(String, String)>,
    lock: crate::lock::Lock,
    report_opts: crate::report::Options,
    pad_volume: Option<PathBuf>,
) -> Result<(), String> {
    if app.state::<PlayState>().0.lock().unwrap().state == "running" {
        return Err("The game is already running.".into());
    }
    if !exe.is_file() {
        return Err(format!("fefw.exe was not found at {}. Run Set up first.", crate::dump::fwd(exe)));
    }
    let is_pkg = crate::is_package_dir(launcher_dir);
    if is_pkg {
        if let Some(exe_dir) = exe.parent() {
            sync_runtime_files(launcher_dir, exe_dir)?;
        }
    }
    check_runtime_dll(exe, is_pkg)?;
    let runner = runner(runner_setting)?;
    let app2 = app.clone();
    let dir = game_dir.to_path_buf();
    let exe = exe.to_path_buf();
    let launcher_dir = launcher_dir.to_path_buf();
    set_status(app, Status { state: "running".into(), message: "Starting fefw.exe...".into(), ..Default::default() });
    std::thread::spawn(move || {
        let mut cmd = exe_command(&exe, &dir, &runner, &extra_env);
        // the upscaler DLLs ship next to the launcher (upscalers/fsr, upscalers/streamline), which need not be the run folder
        // (on Linux as fefw.exe sees it under Wine: Z:/...)
        if cfg!(windows) {
            cmd.env("NXRT_LAUNCHER_DIR", &launcher_dir);
        } else {
            cmd.env("NXRT_LAUNCHER_DIR", crate::dump::game_path(&launcher_dir));
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no stray console
        }
        let started = SystemTime::now();
        let spawned = cmd.spawn();
        drop(lock); // an update or a rebuild now finds the process
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                let what = if runner.is_empty() { String::new() } else { format!(" ({})", runner.join(" ")) };
                set_status(
                    &app2,
                    Status { state: "exited".into(), crashed: true, message: format!("Could not start fefw.exe: {e}{what}"), ..Default::default() },
                );
                return;
            }
        };
        set_status(&app2, Status { state: "running".into(), message: format!("fefw.exe started (process {})", child.id()), ..Default::default() });
        if minimize {
            if let Some(w) = app2.get_webview_window("main") {
                let _ = w.minimize();
            }
        }
        let volume = pad_volume.map(crate::pad_volume::Session::start);
        let (code, wait_err) = match child.wait() {
            Ok(s) => (s.code(), None),
            Err(e) => (None, Some(e.to_string())),
        };
        if let Some(v) = volume {
            v.finish();
        }
        let files = report_files(&dir, started);
        let crash_file = files.iter().any(|f| f.fresh && f.name != "fefw.log");
        let crashed = crash_file || (code != Some(0));
        // Code 11 is the CPU check's exit (code 4 on releases <= 0.5.1, where it collided with the crash handler so a fresh
        // fefw_fatal.txt disambiguated it, #82, #269). fefw_fatal.txt is also written for other problems found before the game
        // starts (the game's files cannot be read, #142): those show its explanation, after its first line.
        let fatal_text = files
            .iter()
            .any(|f| f.fresh && f.name == "fefw_fatal.txt")
            .then(|| std::fs::read_to_string(dir.join("fefw_fatal.txt")).unwrap_or_default());
        let cpu_fatal = is_cpu_fatal(code, fatal_text.as_deref());
        let mut other_fatal = fatal_text.filter(|_| !cpu_fatal).map(|t| fatal_message(&t)).filter(|m| !m.is_empty());
        // a crash report that starts with the cause the game found beforehand (an incomplete dump, #64)
        if other_fatal.is_none() && files.iter().any(|f| f.fresh && f.name == "fefw_crash.txt") {
            other_fatal = likely_cause(&std::fs::read_to_string(dir.join("fefw_crash.txt")).unwrap_or_default());
        }
        // a run that ended badly because the system ran out of memory, which most such ends do not say themselves
        if other_fatal.is_none()
            && !cpu_fatal
            && code != Some(0)
            && files.iter().any(|f| f.fresh && f.name == "fefw.log")
            && crate::memory::ran_out(&crate::memory::log_tail(&dir.join("fefw.log")))
        {
            other_fatal = Some(crate::memory::OUT_OF_MEMORY.to_string());
        }
        let message = exit_message(wait_err.as_deref(), code, other_fatal.as_deref(), cpu_fatal, crate::cpu::build_variant().is_some());
        // Snapshot the finished run's log, crash files, and any due anonymous check-in before Play becomes available again,
        // so an immediate restart cannot truncate or rotate them before the background upload runs.
        let prepared_exit = crate::report::prepare_exit(&report_opts, &dir, code, &files, other_fatal.as_deref());
        set_status(&app2, Status { state: "exited".into(), code, crashed, files, message });
        if !prepared_exit.is_empty() {
            std::thread::spawn(move || {
                let _ = crate::report::send_exit(prepared_exit);
            });
        }
        if minimize {
            if let Some(w) = app2.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }
    });
    Ok(())
}

/// STEAM_COMPAT_MOUNTS for the folders the game reads (`dirs`, Linux paths) that Steam's container cannot see by itself, or None.
/// Proton 8 and newer run inside the Steam Linux Runtime, which shares only the home folder, /mnt, /media, /run/media and Steam's
/// libraries: a dump in /games or /cracks does not exist inside it, and the game aborts on its first file (#142). Folders inside
/// another one listed are left out; a path holding ':' (the list separator) cannot be passed.
pub fn container_mounts(dirs: &[PathBuf], home: Option<&Path>) -> Option<String> {
    let shared = ["/mnt", "/media", "/run/media"];
    let mut out: Vec<&Path> = vec![];
    for d in dirs {
        let s = d.to_string_lossy();
        if !s.starts_with('/') || s.contains(':') || shared.iter().any(|p| d.starts_with(p)) || home.is_some_and(|h| d.starts_with(h)) {
            continue;
        }
        if !out.iter().any(|k| d.starts_with(k)) {
            out.retain(|k| !k.starts_with(d));
            out.push(d);
        }
    }
    (!out.is_empty()).then(|| out.iter().map(|d| d.to_string_lossy().into_owned()).collect::<Vec<_>>().join(":"))
}

/// The Linux folders fefw.ini in `dir` points the game at ([fs] romfs, exefs, mods, [aoc] dir, [nvn] shader_cache parent and
/// bc7_cache; Z:/x is /x) and the run folder.
fn ini_dirs(dir: &Path) -> Vec<PathBuf> {
    let ini = crate::ini::Ini::parse(&std::fs::read_to_string(dir.join(crate::settings::GAME_INI)).unwrap_or_default());
    let mut v = vec![dir.to_path_buf()];
    for (s, k, parent) in [
        ("fs", "romfs", false),
        ("fs", "exefs", false),
        ("fs", "mods", false),
        ("aoc", "dir", false),
        ("nvn", "shader_cache", true), // programs.bin and prepare.state live beside spirv/
        ("nvn", "bc7_cache", false),
    ] {
        let p = ini.get(s, k).unwrap_or_default().replace('\\', "/");
        let path = if let Some(rest) = p.strip_prefix("Z:").or_else(|| p.strip_prefix("z:")) {
            Some(PathBuf::from(rest))
        } else if p.starts_with('/') {
            Some(PathBuf::from(p))
        } else {
            None
        };
        if let Some(p) = path {
            v.push(if parent { p.parent().map(Path::to_path_buf).unwrap_or(p) } else { p });
        }
    }
    v
}

/// "The game stopped: <cause>" from a crash report whose first line is "LIKELY CAUSE: <cause>" (runtime crash_set_hint), else None.
pub(crate) fn likely_cause(report: &str) -> Option<String> {
    let cause = report.lines().next()?.strip_prefix("LIKELY CAUSE: ")?.trim();
    (!cause.is_empty()).then(|| format!("The game stopped: {cause}"))
}

/// Pre-launch exit codes from fefw_main.cpp (distinct from runtime crash code 4 and memguard code 3).
const EXIT_ABI_MISMATCH: i32 = 10;
const EXIT_CPU_TOO_OLD: i32 = 11;

fn is_cpu_fatal(code: Option<i32>, fatal_text: Option<&str>) -> bool {
    code == Some(EXIT_CPU_TOO_OLD)
        || (code == Some(4) && fatal_text.is_some_and(|t| t.is_empty() || t.starts_with("fefw cannot start on this processor")))
}

fn exit_message(wait_err: Option<&str>, code: Option<i32>, other_fatal: Option<&str>, cpu_fatal: bool, has_build_variant: bool) -> String {
    match (wait_err, code) {
        (Some(e), _) => format!("Lost track of fefw.exe: {e}"),
        (None, Some(0)) => "fefw.exe exited normally.".to_string(),
        (None, Some(_)) if other_fatal.is_some() => other_fatal.unwrap_or_default().to_string(),
        (None, Some(EXIT_ABI_MISMATCH)) => "fefw.exe and fefw_rt.dll are from different releases. Run Set up again.".to_string(),
        (None, Some(4 | EXIT_CPU_TOO_OLD)) if cpu_fatal => {
            if has_build_variant {
                // fefw.exe was built for another processor (the folder moved, the processor changed): Set up builds the one for this
                "fefw.exe stopped before the game started: it was built for a processor with features this one lacks (fefw_fatal.txt says which). Run Set up again: it builds the version of the game for this processor.".to_string()
            } else {
                "fefw.exe stopped before the game started: this processor lacks CMPXCHG16B, SSE4.2 or POPCNT, which the game needs (an Intel Core i3 / i5 / i7 of 2008 or an AMD FX of 2011, or newer). fefw_fatal.txt says which.".to_string()
            }
        }
        (None, Some(c)) => format!("fefw.exe exited with code {} (0x{:08X}).", c, c as u32),
        (None, None) => "fefw.exe was ended by the system.".to_string(),
    }
}

/// The explanation in fefw_fatal.txt: the text after its first line (a heading), on one line.
pub(crate) fn fatal_message(text: &str) -> String {
    let body = text.split_once('\n').map_or(text, |(_, rest)| rest);
    body.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(windows)]
pub fn open_with_shell(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(hwnd: isize, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    }
    // ShellExecute, not explorer.exe: folders open in the default file manager, files and links in their default program
    let file: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    // SW_SHOWNORMAL; a result of 32 or less is an error code
    let r = unsafe { ShellExecuteW(0, op.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
    if r > 32 {
        Ok(())
    } else {
        Err(format!("Could not open {}: {}", path.display(), std::io::Error::last_os_error()))
    }
}

#[cfg(not(windows))]
pub fn open_with_shell(path: &Path) -> Result<(), String> {
    let mut c = Command::new("xdg-open");
    crate::setup::host_env(&mut c);
    c.arg(path).spawn().map(|_| ()).map_err(|e| format!("Could not open {}: {}", path.display(), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fatal_file_gives_its_explanation() {
        let t = "fefw cannot find the game's files.\n\nThe game's files cannot be read:\n  /x/romfs\n\nRun Set up again.\n";
        assert_eq!(fatal_message(t), "The game's files cannot be read: /x/romfs Run Set up again.");
        assert_eq!(fatal_message(""), "");
        assert_eq!(
            likely_cause("LIKELY CAUSE: the files are incomplete.\n\nHOST EXCEPTION").as_deref(),
            Some("The game stopped: the files are incomplete.")
        );
        assert_eq!(likely_cause("HOST EXCEPTION 0xC0000005\n"), None);
    }

    #[test]
    fn exit_codes_tell_crashes_apart_from_prelaunch_errors() {
        let cpu_txt = Some("fefw cannot start on this processor.\n\nMissing AVX.");
        // Code 4 without fefw_fatal.txt is a regular crash, never a CPU error (#269).
        assert!(!is_cpu_fatal(Some(4), None));
        assert_eq!(exit_message(None, Some(4), None, false, true), "fefw.exe exited with code 4 (0x00000004).");
        // Legacy builds (<= 0.5.1) still report CPU errors with code 4 + fefw_fatal.txt.
        assert!(is_cpu_fatal(Some(4), cpu_txt));
        assert!(exit_message(None, Some(4), None, true, true).contains("features this one lacks"));
        // New builds use dedicated code 11 for CPU errors (even if fefw_fatal.txt could not be written).
        assert!(is_cpu_fatal(Some(EXIT_CPU_TOO_OLD), None));
        assert!(exit_message(None, Some(EXIT_CPU_TOO_OLD), None, true, false).contains("CMPXCHG16B"));
        // Dedicated code 10 for release mismatch.
        assert!(exit_message(None, Some(EXIT_ABI_MISMATCH), None, false, true).contains("different releases"));
    }

    #[test]
    fn folders_outside_the_container_are_mounted() {
        let p = |s: &str| PathBuf::from(s);
        let home = p("/home/me");
        let dirs = [
            p("/home/me/fefw"),
            p("/cracks/ROMs/FEFW/romfs"),
            p("/cracks/ROMs/FEFW/exefs"),
            p("/cracks/ROMs"),
            p("/mnt/sd/x"),
            p("/run/media/me/sd"),
        ];
        assert_eq!(container_mounts(&dirs, Some(&home)).as_deref(), Some("/cracks/ROMs"));
        assert_eq!(container_mounts(&[p("/home/me/a"), p("/media/b"), p("/a:b")], Some(&home)), None);
        assert_eq!(container_mounts(&[p("/games/r"), p("/srv/d")], None).as_deref(), Some("/games/r:/srv/d"));
    }

    #[test]
    fn a_runner_setting_is_split_into_words() {
        if cfg!(windows) {
            assert!(runner("wine").unwrap().is_empty());
        } else {
            assert_eq!(runner("  env WINEPREFIX=/p  wine ").unwrap(), ["env", "WINEPREFIX=/p", "wine"]);
            assert_eq!(runner(r#""/s/Proton - Experimental/proton" run"#).unwrap(), ["/s/Proton - Experimental/proton", "run"]);
            assert_eq!(runner(r"/a\ b/wine '' x").unwrap(), ["/a b/wine", "", "x"]);
            assert!(is_umu(&words("env GAMEID=1 /usr/bin/umu-run")));
            assert!(is_umu(&words("env -u WINEPREFIX -i umu-run")));
            assert!(is_umu(&words("PROTONPATH=/p umu-run")));
            assert_eq!(words(r#""C:\games" "a\"b""#), [r"C:\games", r#"a"b"#]);
            assert!(!is_umu(&words("wine")));
            let vdf = "\"path\"\t\t\"/mnt/a b\"\n  \"require_tool_appid\" \"1628350\"\n";
            assert_eq!(vdf_values(vdf, "path"), ["/mnt/a b"]);
            assert_eq!(vdf_values(vdf, "require_tool_appid"), ["1628350"]);
        }
    }

    #[test]
    fn wine_prefix_is_in_recomplauncher_data() {
        fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<std::ffi::OsString> + 'a {
            move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.into())
        }
        let d = if cfg!(windows) { r"C:\g\recompdata" } else { "/g/recompdata" };
        let home = [("HOME", "/home/me")];
        assert_eq!(proton_prefix(env(&home)), Some(PathBuf::from("/home/me/.local/share/fefw-recomp/proton")), "as before without the launcher");
        assert_eq!(wine_prefix(env(&home)), None, "umu-run and wine keep their own prefix without the launcher");
        let rl = [("HOME", "/home/me"), ("RECOMPLAUNCHER_DATA", d)];
        assert_eq!(proton_prefix(env(&rl)), Some(Path::new(d).join("proton")));
        assert_eq!(wine_prefix(env(&rl)), Some(Path::new(d).join("wine")));
        assert_eq!(wine_prefix(env(&[("RECOMPLAUNCHER_DATA", d), ("WINEPREFIX", "/p")])), None, "a WINEPREFIX the player set wins");
        assert_eq!(wine_prefix(env(&[("RECOMPLAUNCHER_DATA", "")])), None, "empty is not set");
    }

    #[test]
    fn exe_command_wraps_exe_with_runner_and_assignments() {
        let exe = Path::new("/g/fefw.exe");
        let dir = Path::new("/g");
        let r = words(r#"STEAM_COMPAT_DATA_PATH=/pfx "/s/Proton - Experimental/proton" waitforexitandrun"#);
        let mut cmd = exe_command(exe, dir, &r, &[]);
        cmd.args(["--prepare-shaders", "--if-needed"]);
        assert_eq!(cmd.get_program(), "/s/Proton - Experimental/proton");
        let args: Vec<&std::ffi::OsStr> = cmd.get_args().collect();
        assert_eq!(args, ["waitforexitandrun", "/g/fefw.exe", "--prepare-shaders", "--if-needed"]);
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(envs.contains(&(std::ffi::OsStr::new("STEAM_COMPAT_DATA_PATH"), Some(std::ffi::OsStr::new("/pfx")))));

        // direct execution when runner is empty (Windows)
        let mut direct = exe_command(exe, dir, &[], &[]);
        direct.arg("--prepare-shaders");
        assert_eq!(direct.get_program(), "/g/fefw.exe");
        assert_eq!(direct.get_args().collect::<Vec<_>>(), ["--prepare-shaders"]);
    }

    #[test]
    fn runtime_dll_required_only_for_package_builds() {
        let dir = std::env::temp_dir().join(format!("fefw_play_rt_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("fefw.exe");
        std::fs::write(&exe, b"").unwrap();

        // Source builds statically link the runtime and do not ship fefw_rt.dll.
        assert!(check_runtime_dll(&exe, false).is_ok());
        // Package builds require fefw_rt.dll alongside fefw.exe.
        assert!(check_runtime_dll(&exe, true).is_err());
        std::fs::write(dir.join("fefw_rt.dll"), b"").unwrap();
        assert!(check_runtime_dll(&exe, true).is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_runtime_files_copies_and_updates_separate_game_dir() {
        let root = std::env::temp_dir().join(format!("fefw_sync_rt_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install = root.join("install");
        let game = root.join("game");
        std::fs::create_dir_all(install.join("fonts")).unwrap();
        std::fs::create_dir_all(&game).unwrap();

        std::fs::write(install.join("fefw_rt.dll"), b"new-rt-dll").unwrap();
        std::fs::write(install.join("renhdrum.dll"), b"renhdrum-v06").unwrap();
        std::fs::write(install.join("astcdec-avx2-shared.dll"), b"astc-dll").unwrap();
        std::fs::write(install.join("fonts/DejaVuSans.ttf"), b"ttf-bytes").unwrap();
        std::fs::write(install.join("unrelated.dll"), b"skip-me").unwrap();

        // Pre-existing stale runtime DLL and player files in the custom Run folder.
        std::fs::write(game.join("fefw_rt.dll"), b"stale-0213-dll").unwrap();
        std::fs::write(game.join("fefw.ini"), b"[log]\npath = fefw.log\n").unwrap();

        sync_runtime_files(&install, &game).unwrap();
        assert_eq!(std::fs::read(game.join("fefw_rt.dll")).unwrap(), b"new-rt-dll");
        assert_eq!(std::fs::read(game.join("renhdrum.dll")).unwrap(), b"renhdrum-v06");
        assert_eq!(std::fs::read(game.join("astcdec-avx2-shared.dll")).unwrap(), b"astc-dll");
        assert_eq!(std::fs::read(game.join("fonts/DejaVuSans.ttf")).unwrap(), b"ttf-bytes");
        assert!(!game.join("unrelated.dll").exists());
        assert_eq!(std::fs::read(game.join("fefw.ini")).unwrap(), b"[log]\npath = fefw.log\n");

        // Second sync when already up to date is a clean no-op.
        sync_runtime_files(&install, &game).unwrap();
        assert_eq!(std::fs::read(game.join("fefw_rt.dll")).unwrap(), b"new-rt-dll");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_runtime_files_is_noop_when_same_dir() {
        let root = std::env::temp_dir().join(format!("fefw_sync_same_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("fefw_rt.dll"), b"in-place").unwrap();

        sync_runtime_files(&root, &root).unwrap();
        sync_runtime_files(&root, &root.join(".")).unwrap();
        assert_eq!(std::fs::read(root.join("fefw_rt.dll")).unwrap(), b"in-place");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_runtime_files_errors_when_package_dll_missing() {
        let root = std::env::temp_dir().join(format!("fefw_sync_miss_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install = root.join("install");
        let game = root.join("game");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&game).unwrap();

        let err = sync_runtime_files(&install, &game).unwrap_err();
        assert!(err.contains("fefw_rt.dll"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
