mod actions;
mod app;
mod bridge;
mod fonts;
mod markdown;
mod navigation;
mod preview;

use app::{IpcCommand, QuickLookApp};
use eframe::egui;
use std::env;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const IPC_READ_TIMEOUT: Duration = Duration::from_millis(500);
const IPC_MAX_BYTES: u64 = 8192;

fn read_ipc_commands(stream: UnixStream) -> Vec<IpcCommand> {
    let _ = stream.set_read_timeout(Some(IPC_READ_TIMEOUT));
    read_ipc_commands_from(stream.take(IPC_MAX_BYTES))
}

fn read_ipc_commands_from<R: Read>(reader: R) -> Vec<IpcCommand> {
    let mut commands = Vec::new();
    for line in BufReader::new(reader).lines().map_while(Result::ok) {
        if line == "TOGGLE" {
            commands.push(IpcCommand::Toggle);
        } else if let Some(rest) = line.strip_prefix("OPEN:") {
            let trimmed = rest.trim_end_matches(&['\r', '\n'][..]);
            commands.push(IpcCommand::Open(PathBuf::from(trimmed)));
        }
    }
    commands
}

fn socket_path() -> PathBuf {
    if let Ok(runtime_dir) = env::var("XDG_RUNTIME_DIR") {
        if !runtime_dir.is_empty() {
            return PathBuf::from(runtime_dir).join("lynkeus.sock");
        }
    }
    let raw_user = env::var("USER").unwrap_or_else(|_| "user".to_string());
    let user: String = raw_user
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let user = if user.is_empty() { "user" } else { &user };
    let dir = PathBuf::from(format!("/tmp/lynkeus-{user}"));
    if !dir.exists() {
        use std::os::unix::fs::DirBuilderExt;
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir);
    } else {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    dir.join("lynkeus.sock")
}

fn lock_path_for(sock_path: &Path) -> PathBuf {
    let mut name = sock_path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

fn acquire_lockfile(lock_path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(lock_path)?;
    file.lock()?;
    Ok(file)
}

fn try_send_command(sock: &Path, target_path: Option<&Path>) -> bool {
    if let Ok(mut stream) = UnixStream::connect(sock) {
        let msg = match target_path {
            Some(p) => format!("OPEN:{}\n", p.display()),
            None => "TOGGLE\n".to_string(),
        };
        if stream.write_all(msg.as_bytes()).is_ok() {
            return true;
        }
    }
    false
}

struct SingleInstanceSocket {
    sock_path: PathBuf,
    lock_path: PathBuf,
    listener: Option<UnixListener>,
}

impl SingleInstanceSocket {
    fn take_listener(&mut self) -> Option<UnixListener> {
        self.listener.take()
    }
}

impl Drop for SingleInstanceSocket {
    fn drop(&mut self) {
        drop(self.listener.take());
        let _lock = acquire_lockfile(&self.lock_path).ok();
        let _ = std::fs::remove_file(&self.sock_path);
    }
}

enum InstanceAcquisition {
    /// An already-running instance accepted the forwarded command.
    Forwarded,
    /// No running instance exists and no file path was specified.
    NoTarget,
    /// This process acquired ownership of the single-instance Unix socket.
    Acquired(SingleInstanceSocket),
}

/// Coordinates single-instance handoff using an advisory `flock` lockfile so
/// simultaneous launches cannot race on stale-socket removal or `bind`.
fn acquire_or_forward(sock_path: &Path, target_path: Option<&Path>) -> InstanceAcquisition {
    let lock_path = lock_path_for(sock_path);
    let _lock = acquire_lockfile(&lock_path).ok();

    if try_send_command(sock_path, target_path) {
        return InstanceAcquisition::Forwarded;
    }

    // Connection failed: socket is absent or stale from a previously exited process.
    let _ = std::fs::remove_file(sock_path);

    if target_path.is_none() {
        return InstanceAcquisition::NoTarget;
    }

    let listener = UnixListener::bind(sock_path).ok();
    if listener.is_some() {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(sock_path, std::fs::Permissions::from_mode(0o600));
    }

    InstanceAcquisition::Acquired(SingleInstanceSocket {
        sock_path: sock_path.to_path_buf(),
        lock_path,
        listener,
    })
}

/// Converts a CLI argument (plain path or `file://` URI) into a filesystem path.
fn parse_path_candidate(raw: &str) -> Option<PathBuf> {
    let first_line = raw.lines().next()?.trim();
    if first_line.is_empty() {
        return None;
    }

    let cleaned = if let Some(stripped) = first_line.strip_prefix("file://") {
        url_decode(stripped)
    } else {
        first_line.to_string()
    };

    let path = PathBuf::from(cleaned);
    if path.exists() {
        Some(path)
    } else {
        None
    }
}

fn url_decode(input: &str) -> String {
    let raw = input.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hex = [raw[i + 1], raw[i + 2]];
            if let Ok(s) = std::str::from_utf8(&hex) {
                if let Ok(val) = u8::from_str_radix(s, 16) {
                    bytes.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[derive(Debug, PartialEq)]
enum CliAction {
    Help,
    Daemon,
    Preview(Option<PathBuf>),
}

fn parse_cli_args(args: &[String]) -> CliAction {
    let mut after_sep = false;
    let mut target: Option<&String> = None;

    for arg in args {
        if !after_sep {
            if arg == "--" {
                after_sep = true;
                continue;
            }
            if arg == "--help" || arg == "-h" {
                return CliAction::Help;
            }
            if arg == "--daemon" {
                return CliAction::Daemon;
            }
        }
        if target.is_none() {
            target = Some(arg);
        }
    }

    let path = target.map(|a| parse_path_candidate(a).unwrap_or_else(|| PathBuf::from(a)));
    CliAction::Preview(path)
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();

    let requested_path = match parse_cli_args(&args) {
        CliAction::Help => {
            println!("Lynkeus - Lightweight Quick Preview Utility for KDE Plasma");
            println!("Usage:");
            println!("  lynkeus [--] <file_path>    Preview file (updates if open; closes if same file)");
            println!("  lynkeus                     Close open preview window");
            println!("  lynkeus --daemon            Dolphin Spacebar bridge (no GUI loaded)");
            return Ok(());
        }
        CliAction::Daemon => {
            bridge::run_dolphin_space_bridge();
            return Ok(());
        }
        CliAction::Preview(path) => path,
    };

    // Atomically forward to an existing instance or acquire the single-instance Unix socket
    let sock = socket_path();
    let mut instance = match acquire_or_forward(&sock, requested_path.as_deref()) {
        InstanceAcquisition::Forwarded => return Ok(()),
        InstanceAcquisition::NoTarget => {
            eprintln!("Lynkeus: No file specified to preview. Usage: lynkeus <file>");
            return Ok(());
        }
        InstanceAcquisition::Acquired(guard) => guard,
    };

    let Some(initial_path) = requested_path else {
        return Ok(());
    };

    // Discover system fonts before opening the window (no fonts embedded in the binary)
    let Some(font_defs) = fonts::system_font_definitions() else {
        eprintln!(
            "Lynkeus: No usable TTF/OTF font found on the system (fontconfig / fc-match)."
        );
        drop(instance);
        std::process::exit(1);
    };

    let listener = instance.take_listener();
    let (tx, rx) = mpsc::channel::<IpcCommand>();

    let viewport = egui::ViewportBuilder::default()
        .with_title("Lynkeus")
        .with_app_id("lynkeus")
        .with_inner_size([860.0, 620.0])
        .with_min_inner_size([420.0, 300.0])
        .with_decorations(false) // Frameless modern window in macOS QuickLook style
        .with_transparent(true)
        .with_always_on_top()
        .with_active(true);

    let native_options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        "Lynkeus",
        native_options,
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(font_defs);
            // Lightweight background thread listening on the Unix socket
            if let Some(listener) = listener {
                let ctx = cc.egui_ctx.clone();
                thread::spawn(move || {
                    for stream in listener.incoming().flatten() {
                        for cmd in read_ipc_commands(stream) {
                            let _ = tx.send(cmd);
                            ctx.request_repaint();
                        }
                    }
                });
            }

            Ok(Box::new(QuickLookApp::new(cc.egui_ctx.clone(), initial_path, rx)))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_url_decode_utf8_and_spaces() {
        let encoded = "/home/user/Documents/Desktop%20File%20%C3%9C.pdf";
        assert_eq!(
            url_decode(encoded),
            "/home/user/Documents/Desktop File Ü.pdf"
        );
        assert_eq!(url_decode("/tmp/100%_done.png"), "/tmp/100%_done.png");
        assert_eq!(url_decode("/tmp/file%2"), "/tmp/file%2");
    }

    #[test]
    fn test_parse_path_candidate_with_file_uri() {
        let cargo_toml = format!("file://{}/Cargo.toml\n", env!("CARGO_MANIFEST_DIR"));
        let parsed = parse_path_candidate(&cargo_toml);
        assert!(parsed.is_some());
        assert!(parsed.unwrap().ends_with("Cargo.toml"));
    }

    #[test]
    fn test_parse_path_candidate_nonexistent() {
        assert!(parse_path_candidate("/nonexistent/path/123456789.xyz").is_none());
        assert!(parse_path_candidate("   ").is_none());
    }

    #[test]
    fn test_parse_cli_args_end_of_options() {
        assert_eq!(
            parse_cli_args(&["--help".into()]),
            CliAction::Help
        );
        assert_eq!(
            parse_cli_args(&["--daemon".into()]),
            CliAction::Daemon
        );
        assert_eq!(
            parse_cli_args(&["--".into(), "/tmp/example.png".into()]),
            CliAction::Preview(Some(PathBuf::from("/tmp/example.png")))
        );
        assert_eq!(
            parse_cli_args(&["--".into(), "--daemon".into()]),
            CliAction::Preview(Some(PathBuf::from("--daemon")))
        );
        assert_eq!(
            parse_cli_args(&["--".into()]),
            CliAction::Preview(None)
        );
    }

    #[test]
    fn test_socket_concurrent_launch_has_single_winner() {
        use std::sync::{Arc, Barrier};
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!("kql_sock_race_{}_{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("lynkeus.sock");

        const CONTENDERS: usize = 6;
        let barrier = Arc::new(Barrier::new(CONTENDERS));
        let mut handles = Vec::new();

        for i in 0..CONTENDERS {
            let b = Arc::clone(&barrier);
            let s = sock.clone();
            handles.push(thread::spawn(move || {
                let target = PathBuf::from(format!("/tmp/file_{i}.txt"));
                b.wait();
                acquire_or_forward(&s, Some(&target))
            }));
        }

        let mut winners = Vec::new();
        let mut forwarded = 0usize;
        for h in handles {
            match h.join().unwrap() {
                InstanceAcquisition::Acquired(guard) => winners.push(guard),
                InstanceAcquisition::Forwarded => forwarded += 1,
                InstanceAcquisition::NoTarget => panic!("unexpected NoTarget"),
            }
        }

        assert_eq!(winners.len(), 1, "exactly one contender must bind the socket");
        assert_eq!(forwarded, CONTENDERS - 1);

        // Verify all forwarded commands arrived on the single winning listener
        let mut winner = winners.pop().unwrap();
        let listener = winner.take_listener().expect("winner must own listener");
        listener.set_nonblocking(true).unwrap();

        let mut received = Vec::new();
        for _ in 0..forwarded {
            let (stream, _) = listener.accept().expect("queued forwarded connection");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("OPEN:/tmp/file_"));
            received.push(line);
        }
        assert_eq!(received.len(), CONTENDERS - 1);

        drop(listener);
        drop(winner);
        assert!(!sock.exists(), "socket file should be removed on guard drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_socket_recovers_from_stale_file() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!("kql_sock_stale_{}_{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("lynkeus.sock");

        // Create a stale file where the socket lives
        std::fs::write(&sock, b"stale").unwrap();

        let target = PathBuf::from("/tmp/sample.rs");
        let acquired = acquire_or_forward(&sock, Some(&target));
        match acquired {
            InstanceAcquisition::Acquired(mut guard) => {
                assert!(guard.take_listener().is_some());
            }
            _ => panic!("expected stale socket to be replaced and acquired"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_read_ipc_commands_parses_and_caps_size() {
        let (mut writer, reader) = UnixStream::pair().unwrap();
        writer
            .write_all(b"TOGGLE\nOPEN:/tmp/example.png\n")
            .unwrap();
        writer.shutdown(std::net::Shutdown::Write).unwrap();

        let cmds = read_ipc_commands(reader);
        assert_eq!(cmds.len(), 2);
        assert!(matches!(cmds[0], IpcCommand::Toggle));
        assert!(matches!(&cmds[1], IpcCommand::Open(p) if p == Path::new("/tmp/example.png")));

        // Oversized payload must be capped at IPC_MAX_BYTES without reading trailing commands
        let (mut writer, reader) = UnixStream::pair().unwrap();
        let mut oversized = format!("OPEN:{}\nTOGGLE\n", "a".repeat(20_000));
        let handle = thread::spawn(move || {
            let _ = writer.write_all(oversized.as_bytes());
            let _ = writer.shutdown(std::net::Shutdown::Write);
            oversized.clear();
        });
        let cmds = read_ipc_commands(reader);
        let _ = handle.join();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            IpcCommand::Open(p) => {
                assert_eq!(p.as_os_str().len(), (IPC_MAX_BYTES as usize) - "OPEN:".len());
            }
            _ => panic!("expected capped Open command"),
        }
    }

    #[test]
    fn test_read_ipc_commands_enforces_read_timeout() {
        use std::time::Instant;

        let (_stalled_writer, reader) = UnixStream::pair().unwrap();
        let start = Instant::now();
        let cmds = read_ipc_commands(reader);
        let elapsed = start.elapsed();

        assert!(cmds.is_empty());
        assert!(
            elapsed >= Duration::from_millis(400) && elapsed < Duration::from_secs(3),
            "expected ~500ms read timeout, got {elapsed:?}"
        );
    }
}
