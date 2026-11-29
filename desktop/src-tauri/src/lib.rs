//! Drix DB desktop app.
//!
//! On launch it makes sure a DrixDB server is available on 127.0.0.1:7070 (or $DRIX_PORT):
//! * if one is already running (e.g. started with ./start.sh) the app simply uses it;
//! * otherwise it starts the bundled `drixd` sidecar with its data in the app's data
//!   folder, and stops it gracefully (checkpoint) when the app quits.
//!
//! The first time it creates the local database it generates the admin password,
//! stores it in `<app data>/admin-password` (readable only by you) and hands it to the
//! sign-in screen through the `local_server` command.

use serde::Serialize;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{Manager, RunEvent};

const HOST: &str = "127.0.0.1";
const DEFAULT_PORT: u16 = 7070;

/// Port of the local server: 7070, or the DRIX_PORT environment variable.
fn port() -> u16 {
    std::env::var("DRIX_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT)
}

#[derive(Clone, Default, Serialize)]
struct ServerInfo {
    url: String,
    /// true = this app started the server and owns its lifetime
    managed: bool,
    data_dir: Option<String>,
    admin_user: Option<String>,
    admin_password: Option<String>,
    error: Option<String>,
}

#[derive(Default)]
struct LocalServer {
    child: Mutex<Option<Child>>,
    info: Mutex<ServerInfo>,
}

fn server_running() -> bool {
    let addr: SocketAddr = format!("{HOST}:{}", port()).parse().unwrap();
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
}

/// The sidecar is placed next to the app executable by the bundler.
fn sidecar_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = if cfg!(windows) { "drixd.exe" } else { "drixd" };
    let p = exe.parent()?.join(name);
    p.exists().then_some(p)
}

fn random_password() -> String {
    use rand::Rng;
    const CHARS: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut r = rand::thread_rng();
    (0..20).map(|_| CHARS[r.gen_range(0..CHARS.len())] as char).collect()
}

fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    std::fs::write(path, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn start_server(app_data: &Path) -> Result<(Option<Child>, ServerInfo), String> {
    let mut info = ServerInfo { url: format!("http://{HOST}:{}", port()), ..Default::default() };
    if server_running() {
        // Someone else (./start.sh, another drixd) already serves this port.
        return Ok((None, info));
    }
    let drixd = sidecar_path().ok_or("the bundled drixd server was not found next to the app")?;
    let data_dir = app_data.join("data");
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;
    let pw_file = app_data.join("admin-password");
    let fresh = !data_dir.join("drix.db").exists();

    let mut cmd = Command::new(&drixd);
    cmd.args(["--host", HOST, "--port", &port().to_string(), "--data-dir"]).arg(&data_dir);
    if fresh {
        let pw = random_password();
        write_private(&pw_file, &pw).map_err(|e| format!("cannot save the admin password: {e}"))?;
        // via the environment, so it doesn't show up in the process list
        cmd.env("DRIX_ADMIN_PASSWORD", &pw);
    }
    let log = std::fs::File::create(app_data.join("drixd.log")).map_err(|e| e.to_string())?;
    let child = cmd
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .spawn()
        .map_err(|e| format!("cannot start drixd: {e}"))?;

    // wait until it accepts connections
    let deadline = Instant::now() + Duration::from_secs(10);
    while !server_running() {
        if Instant::now() > deadline {
            return Err(format!("drixd did not start; see {}", app_data.join("drixd.log").display()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    info.managed = true;
    info.data_dir = Some(data_dir.display().to_string());
    info.admin_user = Some("admin".into());
    info.admin_password = std::fs::read_to_string(&pw_file).ok().map(|s| s.trim().to_string());
    Ok((Some(child), info))
}

/// Ask the server to shut down gracefully (it checkpoints), then make sure it is gone.
fn stop_server(mut child: Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGINT);
    }
    #[cfg(not(unix))]
    let _ = child.kill();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[tauri::command]
fn local_server(state: tauri::State<LocalServer>) -> ServerInfo {
    state.info.lock().unwrap().clone()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .manage(LocalServer::default())
        .invoke_handler(tauri::generate_handler![local_server])
        .setup(|app| {
            let state = app.state::<LocalServer>();
            let app_data = app.path().app_data_dir()?;
            std::fs::create_dir_all(&app_data)?;
            match start_server(&app_data) {
                Ok((child, info)) => {
                    *state.child.lock().unwrap() = child;
                    *state.info.lock().unwrap() = info;
                }
                Err(e) => {
                    *state.info.lock().unwrap() =
                        ServerInfo { url: format!("http://{HOST}:{}", port()), error: Some(e), ..Default::default() };
                }
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Drix DB");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            if let Some(child) = handle.state::<LocalServer>().child.lock().unwrap().take() {
                stop_server(child);
            }
        }
    });
}
