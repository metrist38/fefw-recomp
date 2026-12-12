// SPDX-License-Identifier: GPL-3.0-or-later
//! Starts fefw.exe in the run folder, watches it, and reports how it ended. On Linux fefw.exe (a Windows program) runs through a
//! runner: the launcher's `runner` setting, else Steam's own Proton, else umu-run, else wine.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};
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
    /// true after the player clicked Stop while the game is still shutting down
    pub stopping: bool,
    /// true when the finished run was stopped from the launcher
    pub stopped: bool,
    pub code: Option<i32>,
    pub crashed: bool,
    pub files: Vec<ReportFile>,
    pub message: String,
}

impl Default for Status {
    fn default() -> Self {
        Status { state: "idle".into(), stopping: false, stopped: false, code: None, crashed: false, files: vec![], message: String::new() }
    }
}

/// How long Stop waits for a clean shutdown (saving controls.ini and flushing the pipeline cache) before force-terminating.
const STOP_GRACE: Duration = Duration::from_secs(5);

struct StopTarget {
    run_id: u64,
    pid: u32,
    dirs: Vec<PathBuf>,
}

struct Running {
    run_id: u64,
    pid: Option<u32>,
    dirs: Vec<PathBuf>,
    stop_requested: bool,
    exited: bool,
}

#[derive(Default)]
struct Inner {
    status: Status,
    running: Option<Running>,
    next_run_id: u64,
}

#[derive(Default)]
struct Shared {
    inner: Mutex<Inner>,
    changed: Condvar,
}

impl Shared {
    fn begin_run(&self, dirs: Vec<PathBuf>) -> Result<(u64, Status), String> {
        let mut g = self.inner.lock().unwrap();
        if g.status.state == "running" {
            return Err("The game is already running.".into());
        }
        g.next_run_id += 1;
        let run_id = g.next_run_id;
        let status = Status { state: "running".into(), message: "Starting fefw.exe...".into(), ..Default::default() };
        g.status = status.clone();
        g.running = Some(Running { run_id, pid: None, dirs, stop_requested: false, exited: false });
        Ok((run_id, status))
    }

    fn record_spawn(&self, run_id: u64, pid: u32) -> (Option<Status>, Option<Vec<PathBuf>>) {
        let mut g = self.inner.lock().unwrap();
        let Some(r) = g.running.as_mut().filter(|r| r.run_id == run_id) else {
            return (None, None);
        };
        r.pid = Some(pid);
        if r.stop_requested {
            return (None, Some(r.dirs.clone()));
        }
        let status = Status { state: "running".into(), message: format!("fefw.exe started (process {pid})"), ..Default::default() };
        g.status = status.clone();
        (Some(status), None)
    }

    fn request_stop(&self) -> (Option<Status>, Option<StopTarget>) {
        let mut g = self.inner.lock().unwrap();
        let Some(r) = g.running.as_mut() else {
            return (None, None);
        };
        if r.exited || r.stop_requested {
            return (None, None);
        }
        r.stop_requested = true;
        let target = r.pid.map(|pid| StopTarget { run_id: r.run_id, pid, dirs: r.dirs.clone() });
        let status = Status { state: "running".into(), stopping: true, message: "Stopping fefw.exe...".into(), ..Default::default() };
        g.status = status.clone();
        (Some(status), target)
    }

    /// Marks the child process as reaped so any stop escalation thread wakes up immediately without touching a reused PID,
    /// while keeping `status.state == "running"` until post-exit log snapshotting finishes.
    fn mark_exited(&self, run_id: u64) -> bool {
        let mut g = self.inner.lock().unwrap();
        let mut stopped = false;
        if let Some(r) = g.running.as_mut().filter(|r| r.run_id == run_id) {
            r.exited = true;
            r.pid = None;
            stopped = r.stop_requested;
        }
        self.changed.notify_all();
        stopped
    }

    fn finish_run(&self, run_id: u64, status: Status) {
        let mut g = self.inner.lock().unwrap();
        if g.running.as_ref().is_some_and(|r| r.run_id == run_id) {
            g.running = None;
        }
        g.status = status;
        self.changed.notify_all();
    }

    /// Waits up to `timeout` for `run_id`'s process to exit. Returns `true` if it has exited, `false` if still running.
    fn wait_for_exit(&self, run_id: u64, timeout: Duration) -> bool {
        let still_alive = |inner: &Inner| inner.running.as_ref().is_some_and(|r| r.run_id == run_id && !r.exited);
        let mut g = self.inner.lock().unwrap();
        if !still_alive(&g) {
            return true;
        }
        if timeout.is_zero() {
            return false;
        }
        let deadline = Instant::now() + timeout;
        while still_alive(&g) {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if rem.is_zero() {
                return false;
            }
            let (next, res) = self.changed.wait_timeout(g, rem).unwrap();
            g = next;
            if res.timed_out() {
                return !still_alive(&g);
            }
        }
        true
    }
}

#[derive(Clone, Default)]
pub struct PlayState(Arc<Shared>);

impl PlayState {
    pub fn status(&self) -> Status {
        self.0.inner.lock().unwrap().status.clone()
    }

    pub fn is_running(&self) -> bool {
        self.0.inner.lock().unwrap().status.state == "running"
    }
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
            return Ok(vec![r.to_string()]);
        }
    }
    Err("fefw.exe is a Windows program: on Linux it runs through Proton or Wine. Install Steam and its Proton (Library, Tools, Proton Experimental), umu-launcher (umu-run) or \
         Wine, or set the runner in Settings."
        .into())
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
/// starts a game), and STEAM_COMPAT_* set. The prefix is ~/.local/share/fefw-recomp/proton.
fn steam_proton() -> Option<Vec<String>> {
    let (root, libs) = steam_libraries()?;
    let pdir = pick_proton(&libs)?;
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?
        .join("fefw-recomp/proton");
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
    let play_state = app.state::<PlayState>().inner().clone();
    if play_state.is_running() {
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
    let mut dirs = vec![dir.clone()];
    if let Some(exe_dir) = exe.parent() {
        if !dirs.iter().any(|d| same_dir(d, exe_dir)) {
            dirs.push(exe_dir.to_path_buf());
        }
    }
    let shared = Arc::clone(&play_state.0);
    let (run_id, starting_status) = shared.begin_run(dirs)?;
    let _ = app.emit("game-status", starting_status);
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
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Its own process group so Stop can signal the runner and anything it starts in the group.
            cmd.process_group(0);
        }
        let started = SystemTime::now();
        let spawned = cmd.spawn();
        drop(lock); // an update or a rebuild now finds the process
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                let what = if runner.is_empty() { String::new() } else { format!(" ({})", runner.join(" ")) };
                let s =
                    Status { state: "exited".into(), crashed: true, message: format!("Could not start fefw.exe: {e}{what}"), ..Default::default() };
                shared.finish_run(run_id, s.clone());
                let _ = app2.emit("game-status", s);
                return;
            }
        };
        let pid = child.id();
        let (started_status, stop_now_dirs) = shared.record_spawn(run_id, pid);
        if let Some(stop_dirs) = stop_now_dirs {
            let shared_stop = Arc::clone(&shared);
            std::thread::spawn(move || stop_process(&shared_stop, run_id, pid, &stop_dirs, STOP_GRACE));
        } else {
            if let Some(s) = started_status {
                let _ = app2.emit("game-status", s);
            }
            if minimize {
                if let Some(w) = app2.get_webview_window("main") {
                    let _ = w.minimize();
                }
            }
        }
        let volume = pad_volume.map(crate::pad_volume::Session::start);
        let (code, wait_err) = match child.wait() {
            Ok(s) => (s.code(), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let stopped = shared.mark_exited(run_id);
        if let Some(v) = volume {
            v.finish();
        }
        let files = report_files(&dir, started);
        let crash_file = files.iter().any(|f| f.fresh && f.name != "fefw.log");
        let crashed = crash_file || (!stopped && code != Some(0));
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
            && (!stopped || crash_file)
            && code != Some(0)
            && files.iter().any(|f| f.fresh && f.name == "fefw.log")
            && crate::memory::ran_out(&crate::memory::log_tail(&dir.join("fefw.log")))
        {
            other_fatal = Some(crate::memory::OUT_OF_MEMORY.to_string());
        }
        let message = exit_message(wait_err.as_deref(), code, other_fatal.as_deref(), cpu_fatal, crate::cpu::build_variant().is_some(), stopped);
        // Snapshot the finished run's log, crash files, and any due anonymous check-in before Play becomes available again,
        // so an immediate restart cannot truncate or rotate them before the background upload runs.
        let prepared_exit = crate::report::prepare_exit(&report_opts, &dir, code, stopped, &files, other_fatal.as_deref());
        let final_status = Status { state: "exited".into(), stopping: false, stopped, code, crashed, files, message };
        shared.finish_run(run_id, final_status.clone());
        let _ = app2.emit("game-status", final_status);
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

/// Stops the running game: asks it to close cleanly first (so it saves settings and flushes caches), then force-terminates
/// its process tree if it does not exit within [`STOP_GRACE`]. Idempotent when the game is already stopping or has exited.
pub fn stop(app: &AppHandle) -> Result<(), String> {
    let shared = Arc::clone(&app.state::<PlayState>().0);
    let (status, target) = shared.request_stop();
    if let Some(s) = status {
        let _ = app.emit("game-status", s);
    }
    if let Some(target) = target {
        std::thread::spawn(move || stop_process(&shared, target.run_id, target.pid, &target.dirs, STOP_GRACE));
    }
    Ok(())
}

fn stop_process(shared: &Shared, run_id: u64, pid: u32, dirs: &[PathBuf], grace: Duration) {
    if pid == 0 || shared.wait_for_exit(run_id, Duration::ZERO) {
        return;
    }
    #[cfg(windows)]
    {
        let _ = dirs;
        stop_windows(shared, run_id, pid, grace);
    }
    #[cfg(unix)]
    {
        stop_unix(shared, run_id, pid, dirs, grace);
    }
}

#[cfg(windows)]
fn request_close_windows(pid: u32) -> bool {
    const WM_CLOSE: u32 = 0x0010;
    type Hwnd = *mut std::ffi::c_void;
    type Lparam = isize;
    type Wparam = usize;
    type EnumProc = unsafe extern "system" fn(Hwnd, Lparam) -> i32;

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(lp_enum_func: EnumProc, l_param: Lparam) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn PostMessageW(hwnd: Hwnd, msg: u32, w_param: Wparam, l_param: Lparam) -> i32;
    }

    struct State {
        pid: u32,
        visible: Vec<Hwnd>,
    }

    unsafe extern "system" fn collect(hwnd: Hwnd, l_param: Lparam) -> i32 {
        // SAFETY: l_param points to State on the EnumWindows caller's stack for the duration of EnumWindows.
        let st = &mut *(l_param as *mut State);
        let mut owner_pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut owner_pid);
        if owner_pid == st.pid && IsWindowVisible(hwnd) != 0 {
            st.visible.push(hwnd);
        }
        1
    }

    let mut state = State { pid, visible: Vec::new() };
    // SAFETY: collect and &mut state remain valid while EnumWindows runs synchronously.
    unsafe {
        EnumWindows(collect, std::ptr::from_mut(&mut state) as Lparam);
    }
    let mut sent = false;
    for hwnd in state.visible {
        // SAFETY: hwnd came from EnumWindows; PostMessageW is asynchronous and fails cleanly if the window closed.
        if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } != 0 {
            sent = true;
        }
    }
    sent
}

#[cfg(windows)]
fn terminate_process_windows(pid: u32) {
    const PROCESS_TERMINATE: u32 = 0x0001;
    type Handle = *mut std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> Handle;
        fn TerminateProcess(process: Handle, exit_code: u32) -> i32;
        fn CloseHandle(object: Handle) -> i32;
    }

    // SAFETY: OpenProcess returns null on failure; non-null handles are valid until CloseHandle.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(windows)]
fn stop_windows(shared: &Shared, run_id: u64, pid: u32, grace: Duration) {
    let deadline = Instant::now() + grace;
    let mut sent = request_close_windows(pid);
    if !sent {
        // The game may still be starting up and about to create its window: poll briefly before force-killing.
        let window_deadline = Instant::now() + Duration::from_millis(1500).min(grace);
        while !sent {
            let Some(rem) = window_deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if rem.is_zero() {
                break;
            }
            if shared.wait_for_exit(run_id, rem.min(Duration::from_millis(300))) {
                return;
            }
            sent = request_close_windows(pid);
        }
    }
    if sent {
        if let Some(rem) = deadline.checked_duration_since(Instant::now()) {
            if shared.wait_for_exit(run_id, rem) {
                return;
            }
        }
    }
    if shared.wait_for_exit(run_id, Duration::ZERO) {
        return;
    }
    crate::setup::kill_tree(pid);
    terminate_process_windows(pid);
}

#[cfg(target_os = "linux")]
fn parse_ppid(status_text: &str) -> Option<u32> {
    status_text.lines().find_map(|l| l.strip_prefix("PPid:"))?.trim().parse().ok()
}

/// Descendants of `root` from `(pid, ppid)` pairs, deepest first (leaves before parents), excluding `root` and `self_pid`.
#[cfg(target_os = "linux")]
fn descendants_postorder(root: u32, pairs: &[(u32, u32)], self_pid: u32) -> Vec<u32> {
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for &(pid, ppid) in pairs {
        if pid != 0 && pid != ppid {
            children.entry(ppid).or_default().push(pid);
        }
    }
    fn walk(
        cur: u32,
        root: u32,
        self_pid: u32,
        children: &std::collections::HashMap<u32, Vec<u32>>,
        seen: &mut std::collections::HashSet<u32>,
        out: &mut Vec<u32>,
    ) {
        if let Some(kids) = children.get(&cur) {
            for &kid in kids {
                if seen.insert(kid) {
                    walk(kid, root, self_pid, children, seen, out);
                    if kid != root && kid != self_pid {
                        out.push(kid);
                    }
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    seen.insert(root);
    let mut out = Vec::new();
    walk(root, root, self_pid, &children, &mut seen, &mut out);
    out
}

#[cfg(target_os = "linux")]
fn descendants(root: u32) -> Vec<u32> {
    use std::os::unix::fs::MetadataExt;
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut pairs = Vec::new();
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if !std::fs::metadata(e.path()).is_ok_and(|m| m.uid() == me) {
            continue;
        }
        if let Ok(status) = std::fs::read_to_string(e.path().join("status")) {
            if let Some(ppid) = parse_ppid(&status) {
                pairs.push((pid, ppid));
            }
        }
    }
    descendants_postorder(root, &pairs, std::process::id())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn descendants(_root: u32) -> Vec<u32> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn game_pids(dirs: &[PathBuf], exe_only: bool) -> Vec<u32> {
    use std::os::unix::fs::MetadataExt;
    if dirs.is_empty() {
        return Vec::new();
    }
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let self_pid = std::process::id();
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if pid == self_pid || !std::fs::metadata(e.path()).is_ok_and(|m| m.uid() == me) {
            continue;
        }
        let Ok(cmdline) = std::fs::read(e.path().join("cmdline")) else {
            continue;
        };
        let cwd = std::fs::read_link(e.path().join("cwd")).ok();
        let matched = if exe_only {
            crate::headless::is_game_exe(&cmdline, cwd.as_deref(), dirs)
        } else {
            crate::headless::names_game(&cmdline, cwd.as_deref(), dirs)
        };
        if matched {
            out.push(pid);
        }
    }
    out
}

#[cfg(all(unix, not(target_os = "linux")))]
fn game_pids(_dirs: &[PathBuf], _exe_only: bool) -> Vec<u32> {
    Vec::new()
}

#[cfg(unix)]
fn send_signal(sig: &str, pids: &[u32], pgid: Option<u32>) {
    use std::process::Stdio;
    let self_pid = std::process::id();
    let mut unique: Vec<String> = Vec::new();
    for &p in pids {
        if p != 0 && p != self_pid {
            let s = p.to_string();
            if !unique.contains(&s) {
                unique.push(s);
            }
        }
    }
    if !unique.is_empty() {
        let mut cmd = Command::new("kill");
        crate::setup::host_env(&mut cmd);
        cmd.arg(sig).arg("--").args(&unique).stdout(Stdio::null()).stderr(Stdio::null());
        let _ = cmd.status();
    }
    if let Some(g) = pgid.filter(|&g| g != 0 && g != self_pid) {
        let mut cmd = Command::new("kill");
        crate::setup::host_env(&mut cmd);
        cmd.args([sig, "--", &format!("-{g}")]).stdout(Stdio::null()).stderr(Stdio::null());
        let _ = cmd.status();
    }
}

#[cfg(unix)]
fn stop_unix(shared: &Shared, run_id: u64, root_pid: u32, dirs: &[PathBuf], grace: Duration) {
    // Under Proton/Wine, signal direct fefw.exe processes first so the wrapper (_v2-entry-point / proton / umu-run)
    // sees the game exit and cleans up its container without orphaning fefw.exe.
    let exe_pids = game_pids(dirs, true);
    if !exe_pids.is_empty() {
        send_signal("-TERM", &exe_pids, None);
        let first_wait = grace / 2;
        if shared.wait_for_exit(run_id, first_wait) {
            return;
        }
        let still_exe = game_pids(dirs, true);
        let rest_wait = grace.saturating_sub(first_wait);
        if still_exe.is_empty() {
            // fefw.exe exited, only a lingering runner/wrapper remains.
            let mut targets = descendants(root_pid);
            targets.extend(game_pids(dirs, false));
            targets.push(root_pid);
            send_signal("-TERM", &targets, Some(root_pid));
            if shared.wait_for_exit(run_id, rest_wait) {
                return;
            }
        } else {
            // fefw.exe ignored SIGTERM: force-kill it before touching the wrapper so it cannot be orphaned.
            send_signal("-KILL", &still_exe, None);
            if shared.wait_for_exit(run_id, Duration::from_secs(1).min(rest_wait)) {
                return;
            }
        }
    } else {
        let mut targets = descendants(root_pid);
        targets.extend(game_pids(dirs, false));
        targets.push(root_pid);
        send_signal("-TERM", &targets, Some(root_pid));
        if shared.wait_for_exit(run_id, grace) {
            return;
        }
    }
    if shared.wait_for_exit(run_id, Duration::ZERO) {
        return;
    }
    let mut targets = game_pids(dirs, true);
    targets.extend(descendants(root_pid));
    targets.extend(game_pids(dirs, false));
    targets.push(root_pid);
    send_signal("-KILL", &targets, Some(root_pid));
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

fn exit_message(
    wait_err: Option<&str>,
    code: Option<i32>,
    other_fatal: Option<&str>,
    cpu_fatal: bool,
    has_build_variant: bool,
    stopped: bool,
) -> String {
    match (wait_err, code) {
        (Some(e), _) => format!("Lost track of fefw.exe: {e}"),
        (None, _) if other_fatal.is_some() => other_fatal.unwrap_or_default().to_string(),
        (None, _) if stopped => "fefw.exe was stopped from the launcher.".to_string(),
        (None, Some(0)) => "fefw.exe exited normally.".to_string(),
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

pub fn open_with_shell(path: &Path) -> Result<(), String> {
    let mut c = Command::new(if cfg!(windows) { "explorer.exe" } else { "xdg-open" });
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
        assert_eq!(exit_message(None, Some(4), None, false, true, false), "fefw.exe exited with code 4 (0x00000004).");
        // Legacy builds (<= 0.5.1) still report CPU errors with code 4 + fefw_fatal.txt.
        assert!(is_cpu_fatal(Some(4), cpu_txt));
        assert!(exit_message(None, Some(4), None, true, true, false).contains("features this one lacks"));
        // New builds use dedicated code 11 for CPU errors (even if fefw_fatal.txt could not be written).
        assert!(is_cpu_fatal(Some(EXIT_CPU_TOO_OLD), None));
        assert!(exit_message(None, Some(EXIT_CPU_TOO_OLD), None, true, false, false).contains("CMPXCHG16B"));
        // Dedicated code 10 for release mismatch.
        assert!(exit_message(None, Some(EXIT_ABI_MISMATCH), None, false, true, false).contains("different releases"));
        // Stopped from the launcher reports cleanly regardless of signal / non-zero code, unless a fatal cause exists.
        assert_eq!(exit_message(None, None, None, false, true, true), "fefw.exe was stopped from the launcher.");
        assert_eq!(exit_message(None, Some(1), None, false, true, true), "fefw.exe was stopped from the launcher.");
        assert_eq!(exit_message(None, Some(0), None, false, true, true), "fefw.exe was stopped from the launcher.");
        assert_eq!(exit_message(None, None, Some("The game stopped: incomplete."), false, true, true), "The game stopped: incomplete.");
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

    #[test]
    fn play_state_tracks_running_stopping_and_prespawn_stop() {
        let state = PlayState::default();
        assert!(!state.is_running());
        assert_eq!(state.status().state, "idle");
        // Stopping while idle is a safe no-op.
        assert!(state.0.request_stop().0.is_none());

        // Start a run and request Stop BEFORE spawn completes (pid not recorded yet).
        let (run_id, starting) = state.0.begin_run(vec![PathBuf::from("/game")]).unwrap();
        assert!(state.is_running());
        assert_eq!(starting.state, "running");
        assert!(!starting.stopping);
        assert!(state.0.begin_run(vec![]).is_err(), "cannot start twice");

        let (stopping_status, target) = state.0.request_stop();
        assert!(stopping_status.expect("transitions to stopping").stopping);
        assert!(target.is_none(), "no pid yet until spawn completes");
        // Second stop request is idempotent.
        assert!(state.0.request_stop().0.is_none());

        // Spawn completes after Stop was already clicked: returns stop dirs immediately without clobbering stopping status.
        let (started_status, stop_now_dirs) = state.0.record_spawn(run_id, 4242);
        assert!(started_status.is_none());
        assert_eq!(stop_now_dirs.as_deref(), Some(&[PathBuf::from("/game")][..]));
        assert!(state.status().stopping);

        // Exiting wakes waiters and reports stopped = true, while keeping state = "running" until finish_run.
        assert!(!state.0.wait_for_exit(run_id, Duration::ZERO));
        assert!(state.0.mark_exited(run_id));
        assert!(state.0.wait_for_exit(run_id, Duration::ZERO));
        assert!(state.is_running());
        // Stop after exit is a no-op.
        assert!(state.0.request_stop().0.is_none());

        state.0.finish_run(run_id, Status { state: "exited".into(), stopped: true, ..Default::default() });
        assert!(!state.is_running());
        assert!(state.status().stopped);
        assert!(!state.status().stopping);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_tree_parsing_orders_descendants_leaves_first() {
        assert_eq!(parse_ppid("Name:\tfoo\nPPid:\t1234\nUid:\t1000\n"), Some(1234));
        assert_eq!(parse_ppid("Name:\tfoo\n"), None);

        let pairs = [(10, 1), (20, 10), (30, 20), (40, 20), (21, 10), (99, 1)];
        let desc = descendants_postorder(10, &pairs, 999);
        // Leaves 30 and 40 must appear before their parent 20; unrelated 99 and root 10 are excluded.
        let pos = |p: u32| desc.iter().position(|&x| x == p).expect("present");
        assert!(pos(30) < pos(20));
        assert!(pos(40) < pos(20));
        assert!(desc.contains(&21));
        assert!(!desc.contains(&10));
        assert!(!desc.contains(&99));
        // Self PID is never included.
        assert!(!descendants_postorder(10, &pairs, 30).contains(&30));
    }

    #[cfg(unix)]
    #[test]
    fn stop_process_terminates_normal_and_sigterm_ignoring_children() {
        use std::os::unix::process::CommandExt;

        let run_case = |script: &str, grace: Duration| {
            let shared = Arc::new(Shared::default());
            let (run_id, _) = shared.begin_run(vec![]).unwrap();
            let mut cmd = Command::new("sh");
            cmd.args(["-c", script]).process_group(0);
            let mut child = cmd.spawn().unwrap();
            let pid = child.id();
            shared.record_spawn(run_id, pid);

            let wait_shared = Arc::clone(&shared);
            let waiter = std::thread::spawn(move || {
                let status = child.wait().unwrap();
                wait_shared.mark_exited(run_id);
                status
            });

            // Let the shell install any trap / spawn its child before stopping.
            std::thread::sleep(Duration::from_millis(80));
            let (_, target) = shared.request_stop();
            let target = target.unwrap();
            stop_process(&shared, target.run_id, target.pid, &target.dirs, grace);

            let status = waiter.join().unwrap();
            assert!(!status.success(), "stopped process should not succeed normally");
            assert!(shared.wait_for_exit(run_id, Duration::ZERO));
        };

        // 1. Cooperative process (and its child) exits promptly on SIGTERM.
        run_case("sleep 30 & wait", Duration::from_secs(3));
        // 2. Stubborn process that ignores SIGTERM is force-killed after the grace period.
        run_case("trap '' TERM; sleep 30", Duration::from_millis(200));
    }
}
