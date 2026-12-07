use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct DevServerView {
    pub port: u16,
    pub url: String,
    pub label: String,
}

const COMMON_PORTS: &[(u16, &str)] = &[
    (3000, "Node / Next.js"),
    (3001, "Node"),
    (4173, "Vite preview"),
    (4321, "Astro"),
    (5000, "Flask / .NET"),
    (5173, "Vite"),
    (8000, "HTTP server"),
    (8080, "HTTP server"),
    (8888, "Jupyter"),
    (1420, "Tauri dev"),
    (9000, "HTTP server"),
];

/// Probes common local development ports. Only a successful TCP handshake is
/// reported; the pane itself decides whether the response can be framed.
#[tauri::command(rename_all = "snake_case")]
pub fn detect_dev_servers() -> Vec<DevServerView> {
    let address = IpAddr::V4(Ipv4Addr::LOCALHOST);
    COMMON_PORTS
        .iter()
        .filter_map(|(port, label)| {
            let socket = SocketAddr::new(address, *port);
            TcpStream::connect_timeout(&socket, Duration::from_millis(120))
                .ok()
                .map(|stream| {
                    let _ = stream.set_nodelay(true);
                    DevServerView {
                        port: *port,
                        url: format!("http://localhost:{port}"),
                        label: (*label).to_string(),
                    }
                })
        })
        .collect()
}

/// Sends a native OS notification. The in-app toast remains the primary
/// channel; a denied permission is reported so the caller can ignore it.
#[tauri::command(rename_all = "snake_case")]
pub fn notify_desktop(app: tauri::AppHandle, title: String, body: String) -> Result<(), String> {
    use tauri_plugin_notification::NotificationExt;
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|error| error.to_string())
}

/// Opens an http(s) URL in the system browser. The page itself cannot navigate
/// the shell, so the scheme is validated here.
#[tauri::command(rename_all = "snake_case")]
pub fn open_external(url: String) -> Result<(), String> {
    let url = url.trim();
    if url.is_empty() || url.len() > 4_096 {
        return Err("the URL is empty or too long".to_string());
    }
    if url.chars().any(char::is_control) {
        return Err("the URL contains control characters".to_string());
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("only http and https URLs can be opened".to_string());
    }

    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");

    command
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}
