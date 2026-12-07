use std::io::{Read, Write};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use tauri::State;

use crate::events::GuiEvent;
use crate::state::AppState;

pub struct PtyHandle {
    pub(crate) master: Box<dyn MasterPty + Send>,
    pub(crate) writer: Box<dyn Write + Send>,
    pub(crate) child: Box<dyn Child + Send + Sync>,
}

#[tauri::command(rename_all = "snake_case")]
pub fn pty_open(
    state: State<'_, Arc<AppState>>,
    project: String,
    cols: u16,
    rows: u16,
    shell: Option<String>,
) -> Result<u64, String> {
    let project = std::fs::canonicalize(&project)
        .map_err(|error| format!("invalid project folder: {error}"))?;
    // PowerShell prints the cwd in its prompt; keep the verbatim prefix out of it.
    let cwd = crate::state::display_path(&project);
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| error.to_string())?;

    let mut command = match shell {
        Some(program) => CommandBuilder::new(program),
        None => shell_command(),
    };
    command.cwd(&cwd);
    command.env("TERM", "xterm-256color");
    let child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| error.to_string())?;
    drop(pair.slave);

    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| error.to_string())?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|error| error.to_string())?;
    let master = pair.master;
    let id = state.next_pty.fetch_add(1, Ordering::SeqCst);
    state
        .ptys
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(
            id,
            PtyHandle {
                master,
                writer,
                child,
            },
        );

    let sink = state.sink.clone();
    std::thread::Builder::new()
        .name(format!("aox-gui-pty-{id}"))
        .spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => sink.emit(GuiEvent::Pty {
                        id,
                        data: String::from_utf8_lossy(&buffer[..read]).to_string(),
                    }),
                    Err(_) => break,
                }
            }
            sink.emit(GuiEvent::PtyExit { id, code: None });
        })
        .map_err(|error| error.to_string())?;

    Ok(id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn pty_write(state: State<'_, Arc<AppState>>, id: u64, data: String) -> Result<(), String> {
    let mut ptys = state
        .ptys
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let handle = ptys
        .get_mut(&id)
        .ok_or_else(|| "the terminal is not open".to_string())?;
    handle
        .writer
        .write_all(data.as_bytes())
        .map_err(|error| error.to_string())?;
    handle.writer.flush().map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn pty_resize(
    state: State<'_, Arc<AppState>>,
    id: u64,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let ptys = state
        .ptys
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let handle = ptys
        .get(&id)
        .ok_or_else(|| "the terminal is not open".to_string())?;
    handle
        .master
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn pty_close(state: State<'_, Arc<AppState>>, id: u64) -> Result<(), String> {
    let handle = state
        .ptys
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&id);
    if let Some(mut handle) = handle {
        let _ = handle.child.kill();
        // The reader thread reports the real EOF; do not invent a success code.
        state.sink.emit(GuiEvent::PtyExit { id, code: None });
    }
    Ok(())
}

fn shell_command() -> CommandBuilder {
    #[cfg(windows)]
    {
        CommandBuilder::new("powershell.exe")
    }
    #[cfg(not(windows))]
    {
        CommandBuilder::new(std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string()))
    }
}
