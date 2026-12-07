use std::ffi::{c_void, OsStr};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Result};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{GetFileType, ReadFile, FILE_TYPE_PIPE};
use windows::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, ResumeThread, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, EXTENDED_STARTUPINFO_PRESENT,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
};

use crate::win::Handle;

const INFINITE: u32 = u32::MAX;
const SW_HIDE: u16 = 0;

pub fn run(
    token: HANDLE,
    desktop_override: Option<&str>,
    argv: &[String],
    cwd: &Path,
) -> Result<i32> {
    if argv.is_empty() {
        return Err(anyhow!("empty command"));
    }
    let requested = Path::new(&argv[0])
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let application = if requested.eq_ignore_ascii_case("powershell.exe") {
        powershell_application()?
    } else if requested.eq_ignore_ascii_case("pwsh.exe") {
        pwsh_application(Path::new(&argv[0]))?
    } else {
        return Err(anyhow!(
            "sandbox runner supports pwsh.exe or powershell.exe only"
        ));
    };
    let application_wide: Vec<u16> = application
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let command_line = argv
        .iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let mut command_wide: Vec<u16> = command_line
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let cwd_wide: Vec<u16> = cwd
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // Stop child command lookup from preferring the workspace current directory.
    std::env::set_var("NoDefaultCurrentDirectoryInExePath", "1");

    let job = create_job()?;
    let mut pipes = Pipes::new()?;

    let mut desktop_wide = desktop_override.map(|desk| {
        desk.encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    });
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop_wide
            .as_mut()
            .map_or(PWSTR::null(), |buf| PWSTR(buf.as_mut_ptr())),
        dwFlags: STARTF_USESTDHANDLES,
        wShowWindow: SW_HIDE,
        hStdInput: pipes.stdin_read,
        hStdOutput: pipes.stdout_write,
        hStdError: pipes.stderr_write,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();

    // SAFETY: all handles are valid for the call, the command and cwd are
    // NUL-terminated, and the environment is inherited from this helper.
    let created = unsafe {
        CreateProcessAsUserW(
            Some(token),
            PCWSTR(application_wide.as_ptr()),
            Some(PWSTR(command_wide.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_SUSPENDED,
            None,
            PCWSTR(cwd_wide.as_ptr()),
            &startup,
            &mut process,
        )
    };
    if let Err(error) = created {
        pipes.close();
        return Err(anyhow!("CreateProcessAsUserW failed: {error}"));
    }

    let process_handle = match Handle::new(process.hProcess) {
        Ok(handle) => handle,
        Err(error) => {
            pipes.close();
            close_handle(process.hThread);
            return Err(error);
        }
    };
    let thread_handle = match Handle::new(process.hThread) {
        Ok(handle) => handle,
        Err(error) => {
            terminate(&process_handle, job.raw());
            pipes.close();
            return Err(error);
        }
    };
    if let Err(error) = unsafe { AssignProcessToJobObject(job.raw(), process_handle.raw()) } {
        terminate(&process_handle, job.raw());
        return Err(anyhow!("AssignProcessToJobObject failed: {error}"));
    }
    if unsafe { ResumeThread(thread_handle.raw()) } == u32::MAX {
        terminate(&process_handle, job.raw());
        return Err(anyhow!("ResumeThread failed"));
    }
    drop(thread_handle);

    pipes.close_child_ends();
    let stdout = pipes.take_stdout();
    let stderr = pipes.take_stderr();
    let stdout = SendHandle(stdout);
    let stderr = SendHandle(stderr);
    let stdout_reader = std::thread::spawn(move || forward_pipe(stdout, std::io::stdout()));
    let stderr_reader = std::thread::spawn(move || forward_pipe(stderr, std::io::stderr()));

    // SAFETY: the process handle is valid and WaitForSingleObject accepts it.
    let wait = unsafe { WaitForSingleObject(process_handle.raw(), INFINITE) };
    if wait != WAIT_OBJECT_0 {
        terminate(&process_handle, job.raw());
        let _ = stdout_reader.join();
        let _ = stderr_reader.join();
        return Err(anyhow!("WaitForSingleObject returned {}", wait.0));
    }
    let mut code = 0u32;
    // SAFETY: the process has signaled and the output pointer is valid.
    unsafe { GetExitCodeProcess(process_handle.raw(), &mut code) }
        .map_err(|error| anyhow!("GetExitCodeProcess failed: {error}"))?;
    // Closing the kill-on-close job terminates any descendant that inherited
    // stdio, so the reader threads reach EOF instead of waiting on it forever.
    drop(job);
    let _ = stdout_reader.join();
    let _ = stderr_reader.join();
    drop(process_handle);
    Ok(code as i32)
}

pub fn run_stdio(
    token: HANDLE,
    desktop_override: Option<&str>,
    argv: &[String],
    cwd: &Path,
) -> Result<i32> {
    if argv.is_empty() {
        return Err(anyhow!("empty stdio command"));
    }
    let application = Path::new(&argv[0]);
    if !application.is_absolute()
        || !application.is_file()
        || !application
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err(anyhow!(
            "stdio runner requires an absolute native .exe: {}",
            application.display()
        ));
    }
    let application_wide: Vec<u16> = application
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let command_line = argv
        .iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let mut command_wide: Vec<u16> = command_line
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let cwd_wide: Vec<u16> = cwd
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    std::env::set_var("NoDefaultCurrentDirectoryInExePath", "1");
    let mut handles = stdio_handles()?;
    let mut attributes = ProcThreadAttrs::new(1)?;
    attributes.set_handle_list(&mut handles)?;
    let mut desktop_wide = desktop_override.map(|desk| {
        desk.encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    });
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    if let Some(buf) = desktop_wide.as_mut() {
        startup.StartupInfo.lpDesktop = PWSTR(buf.as_mut_ptr());
    }
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.wShowWindow = SW_HIDE;
    startup.StartupInfo.hStdInput = handles[0];
    startup.StartupInfo.hStdOutput = handles[1];
    startup.StartupInfo.hStdError = handles[2];
    startup.lpAttributeList = attributes.list();

    let job = create_stdio_job()?;
    let mut process = PROCESS_INFORMATION::default();
    let creation_flags: PROCESS_CREATION_FLAGS =
        CREATE_SUSPENDED | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT;
    // SAFETY: the application and cwd are NUL-terminated; the std handles are
    // inheritable and whitelisted by the attribute list; startup points to a
    // STARTUPINFOEXW whose first member is STARTUPINFOW.
    let created = unsafe {
        CreateProcessAsUserW(
            Some(token),
            PCWSTR(application_wide.as_ptr()),
            Some(PWSTR(command_wide.as_mut_ptr())),
            None,
            None,
            true,
            creation_flags,
            None,
            PCWSTR(cwd_wide.as_ptr()),
            &startup as *const STARTUPINFOEXW as *const STARTUPINFOW,
            &mut process,
        )
    };
    if let Err(error) = created {
        return Err(anyhow!("CreateProcessAsUserW(stdio) failed: {error}"));
    }
    let process_handle = match Handle::new(process.hProcess) {
        Ok(handle) => handle,
        Err(error) => {
            close_handle(process.hThread);
            return Err(error);
        }
    };
    let thread_handle = match Handle::new(process.hThread) {
        Ok(handle) => handle,
        Err(error) => {
            terminate(&process_handle, job.raw());
            return Err(error);
        }
    };
    if let Err(error) = unsafe { AssignProcessToJobObject(job.raw(), process_handle.raw()) } {
        terminate(&process_handle, job.raw());
        return Err(anyhow!("AssignProcessToJobObject failed: {error}"));
    }
    if unsafe { ResumeThread(thread_handle.raw()) } == u32::MAX {
        terminate(&process_handle, job.raw());
        return Err(anyhow!("ResumeThread failed"));
    }
    drop(thread_handle);
    // SAFETY: the process handle is valid; the child owns the inherited stdio
    // handles and the helper never reads or writes protocol bytes.
    let wait = unsafe { WaitForSingleObject(process_handle.raw(), INFINITE) };
    if wait != WAIT_OBJECT_0 {
        terminate(&process_handle, job.raw());
        return Err(anyhow!("WaitForSingleObject returned {}", wait.0));
    }
    let mut code = 0u32;
    // SAFETY: the process has signaled and the output pointer is valid.
    unsafe { GetExitCodeProcess(process_handle.raw(), &mut code) }
        .map_err(|error| anyhow!("GetExitCodeProcess failed: {error}"))?;
    drop(job);
    Ok(code as i32)
}

fn stdio_handles() -> Result<[HANDLE; 3]> {
    let mut handles = [HANDLE::default(); 3];
    for (index, which) in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
        .into_iter()
        .enumerate()
    {
        // SAFETY: GetStdHandle has no pointer inputs.
        let handle = unsafe { GetStdHandle(which) }
            .map_err(|error| anyhow!("GetStdHandle failed: {error}"))?;
        if handle.is_invalid() {
            return Err(anyhow!("helper stdio handle is unavailable"));
        }
        let kind = unsafe { GetFileType(handle) };
        if kind != FILE_TYPE_PIPE {
            return Err(anyhow!("helper stdio handle {} is not a pipe", index + 1));
        }
        // SAFETY: the handle belongs to this process and the flag is valid.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
            .map_err(|error| anyhow!("SetHandleInformation failed: {error}"))?;
        handles[index] = handle;
    }
    Ok(handles)
}

struct ProcThreadAttrs {
    storage: Vec<u64>,
}

impl ProcThreadAttrs {
    fn new(count: u32) -> Result<Self> {
        let mut size = 0usize;
        // SAFETY: the sizing call writes only the required size.
        unsafe {
            let _ = InitializeProcThreadAttributeList(None, count, None, &mut size);
        }
        if size == 0 {
            return Err(anyhow!(
                "InitializeProcThreadAttributeList returned no size"
            ));
        }
        let words = size.div_ceil(std::mem::size_of::<u64>());
        let mut storage = vec![0u64; words];
        // SAFETY: storage is 8-byte aligned and sized from the preceding query.
        unsafe {
            InitializeProcThreadAttributeList(
                Some(LPPROC_THREAD_ATTRIBUTE_LIST(
                    storage.as_mut_ptr().cast::<c_void>(),
                )),
                count,
                None,
                &mut size,
            )
            .map_err(|error| anyhow!("InitializeProcThreadAttributeList failed: {error}"))?;
        }
        Ok(Self { storage })
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.storage.as_mut_ptr().cast::<c_void>())
    }

    fn set_handle_list(&mut self, handles: &mut [HANDLE]) -> Result<()> {
        // SAFETY: the handle array outlives the CreateProcess call and the
        // attribute list was sized for exactly one attribute.
        unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(handles.as_ptr().cast::<c_void>()),
                std::mem::size_of_val(handles),
                None,
                None,
            )
        }
        .map_err(|error| anyhow!("UpdateProcThreadAttribute(HANDLE_LIST) failed: {error}"))
    }
}

impl Drop for ProcThreadAttrs {
    fn drop(&mut self) {
        // SAFETY: the attribute list was initialized and is deleted once.
        unsafe {
            DeleteProcThreadAttributeList(self.list());
        }
    }
}

pub(crate) fn pwsh_application(requested: &Path) -> Result<PathBuf> {
    pwsh_application_from(
        requested,
        std::env::var_os("ProgramFiles").as_deref(),
        std::env::var_os("ProgramW6432").as_deref(),
        std::env::var_os("ProgramFiles(x86)").as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
}

pub(crate) fn pwsh_application_from(
    requested: &Path,
    program_files: Option<&OsStr>,
    program_w6432: Option<&OsStr>,
    program_files_x86: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> Result<PathBuf> {
    if requested.is_absolute() && is_spawnable_file(requested) {
        return Ok(requested.to_path_buf());
    }
    let mut candidates = Vec::new();
    for base in [program_files, program_w6432, program_files_x86]
        .into_iter()
        .flatten()
    {
        if !base.is_empty() {
            candidates.push(
                PathBuf::from(base)
                    .join("PowerShell")
                    .join("7")
                    .join("pwsh.exe"),
            );
        }
    }
    candidates.push(PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"));
    if let Some(path_env) = path_env {
        for entry in std::env::split_paths(path_env) {
            let trimmed = entry.to_string_lossy();
            let cleaned = trimmed.trim().trim_matches('"');
            if cleaned.is_empty() {
                continue;
            }
            candidates.push(PathBuf::from(cleaned).join("pwsh.exe"));
        }
    }
    candidates
        .into_iter()
        .find(|candidate| is_spawnable_file(candidate))
        .ok_or_else(|| anyhow!("pwsh.exe not found in Program Files or PATH"))
}

fn is_spawnable_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() || metadata.file_type().is_symlink())
}

pub(crate) fn powershell_application() -> Result<std::path::PathBuf> {
    let mut buffer = vec![0u16; 260];
    // SAFETY: buffer is writable and its length is passed through the slice.
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) };
    if length == 0 || length as usize >= buffer.len() {
        return Err(anyhow!("GetSystemDirectoryW failed"));
    }
    let system = std::path::PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize]));
    let application = system
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if !application.is_file() {
        return Err(anyhow!(
            "powershell.exe not found under {}",
            system.display()
        ));
    }
    Ok(application)
}

fn create_job() -> Result<Handle> {
    // SAFETY: unnamed job creation has no pointer inputs.
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
        .map_err(|error| anyhow!("CreateJobObjectW failed: {error}"))?;
    let job = Handle::new(job)?;
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: info is initialized and the size matches the structure.
    unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
    .map_err(|error| anyhow!("SetInformationJobObject failed: {error}"))?;
    Ok(job)
}

fn create_stdio_job() -> Result<Handle> {
    let job = create_job()?;
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_JOB_MEMORY
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    info.ProcessMemoryLimit = 1024 * 1024 * 1024;
    info.JobMemoryLimit = 2 * 1024 * 1024 * 1024;
    info.BasicLimitInformation.ActiveProcessLimit = 32;
    // SAFETY: info is initialized and the size matches the structure.
    unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    }
    .map_err(|error| anyhow!("SetInformationJobObject(stdio limits) failed: {error}"))?;
    Ok(job)
}

struct Pipes {
    stdin_read: HANDLE,
    stdin_write: HANDLE,
    stdout_read: HANDLE,
    stdout_write: HANDLE,
    stderr_read: HANDLE,
    stderr_write: HANDLE,
}

impl Pipes {
    fn new() -> Result<Self> {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: true.into(),
        };
        let mut stdin_read = HANDLE::default();
        let mut stdin_write = HANDLE::default();
        let mut stdout_read = HANDLE::default();
        let mut stdout_write = HANDLE::default();
        let mut stderr_read = HANDLE::default();
        let mut stderr_write = HANDLE::default();
        // SAFETY: every output pointer is valid and the attributes are initialized.
        unsafe {
            CreatePipe(&mut stdin_read, &mut stdin_write, Some(&attributes), 0)
                .map_err(|error| anyhow!("CreatePipe(stdin) failed: {error}"))?;
            CreatePipe(&mut stdout_read, &mut stdout_write, Some(&attributes), 0)
                .map_err(|error| anyhow!("CreatePipe(stdout) failed: {error}"))?;
            CreatePipe(&mut stderr_read, &mut stderr_write, Some(&attributes), 0)
                .map_err(|error| anyhow!("CreatePipe(stderr) failed: {error}"))?;
        }
        let pipes = Self {
            stdin_read,
            stdin_write,
            stdout_read,
            stdout_write,
            stderr_read,
            stderr_write,
        };
        // Parent ends must not leak into the child.
        pipes.set_inherit(pipes.stdin_write, false)?;
        pipes.set_inherit(pipes.stdout_read, false)?;
        pipes.set_inherit(pipes.stderr_read, false)?;
        Ok(pipes)
    }

    fn set_inherit(&self, handle: HANDLE, inherit: bool) -> Result<()> {
        // SAFETY: handle is owned by this Pipes and the flag value is valid.
        unsafe {
            windows::Win32::Foundation::SetHandleInformation(
                handle,
                HANDLE_FLAG_INHERIT.0,
                if inherit {
                    HANDLE_FLAG_INHERIT
                } else {
                    HANDLE_FLAGS(0)
                },
            )
        }
        .map_err(|error| anyhow!("SetHandleInformation failed: {error}"))
    }

    fn close_child_ends(&mut self) {
        close_handle(self.stdin_read);
        self.stdin_read = HANDLE::default();
        close_handle(self.stdout_write);
        self.stdout_write = HANDLE::default();
        close_handle(self.stderr_write);
        self.stderr_write = HANDLE::default();
        close_handle(self.stdin_write);
        self.stdin_write = HANDLE::default();
    }

    fn take_stdout(&mut self) -> HANDLE {
        let handle = self.stdout_read;
        self.stdout_read = HANDLE::default();
        handle
    }

    fn take_stderr(&mut self) -> HANDLE {
        let handle = self.stderr_read;
        self.stderr_read = HANDLE::default();
        handle
    }

    fn close(&mut self) {
        for handle in [
            self.stdin_read,
            self.stdin_write,
            self.stdout_read,
            self.stdout_write,
            self.stderr_read,
            self.stderr_write,
        ] {
            close_handle(handle);
        }
    }
}

impl Drop for Pipes {
    fn drop(&mut self) {
        self.close();
    }
}

struct SendHandle(HANDLE);

// SAFETY: a pipe HANDLE is owned by the reader thread and only used there.
unsafe impl Send for SendHandle {}

fn forward_pipe<W: Write>(handle: SendHandle, mut dest: W) {
    let handle = handle.0;
    let mut buffer = [0u8; 8192];
    loop {
        let mut read = 0u32;
        // SAFETY: the buffer is valid for its length and the handle is a pipe read end.
        match unsafe { ReadFile(handle, Some(&mut buffer), Some(&mut read), None) } {
            Ok(()) if read > 0 => {
                if dest.write_all(&buffer[..read as usize]).is_err() {
                    break;
                }
                let _ = dest.flush();
            }
            _ => break,
        }
    }
    close_handle(handle);
}

fn terminate(process: &Handle, job: HANDLE) {
    // SAFETY: both handles are valid; job termination covers descendants.
    unsafe {
        let _ = TerminateJobObject(job, 1);
        let _ = TerminateProcess(process.raw(), 1);
    }
}

fn close_handle(handle: HANDLE) {
    if !handle.is_invalid() {
        // SAFETY: the handle is owned by the caller and closed once.
        unsafe {
            let _ = CloseHandle(handle);
        }
    }
}

fn quote(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .bytes()
            .any(|byte| matches!(byte, b' ' | b'\t' | b'"' | b'\n'))
    {
        return arg.to_string();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    let mut backslashes = 0;
    for character in arg.chars() {
        if character == '\\' {
            backslashes += 1;
        } else if character == '"' {
            quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
            quoted.push('"');
            backslashes = 0;
        } else {
            quoted.push_str(&"\\".repeat(backslashes));
            quoted.push(character);
            backslashes = 0;
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}
