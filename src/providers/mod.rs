pub mod antigravity;
pub mod codex;
pub mod http;

use crate::model::QuotaSnapshot;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, SetHandleInformation, BOOL, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
    CREATE_NO_WINDOW as WIN_CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_INFORMATION,
    STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOW,
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Fetch enabled providers concurrently on short-lived worker threads.
pub fn fetch_all(demo_mode: bool, fetch_ag: bool, fetch_cx: bool) -> QuotaSnapshot {
    if demo_mode {
        return QuotaSnapshot::demo();
    }

    let ag_handle = if fetch_ag || !fetch_cx {
        Some(std::thread::spawn(antigravity::fetch))
    } else {
        None
    };
    let cx_handle = if fetch_cx {
        Some(std::thread::spawn(codex::fetch))
    } else {
        None
    };

    let antigravity = match ag_handle {
        Some(h) => h.join().unwrap_or_else(|_| {
            crate::model::ProviderQuota::error(
                crate::model::ProviderId::Antigravity,
                "Worker panicked",
            )
        }),
        None => crate::model::ProviderQuota::loading(crate::model::ProviderId::Antigravity),
    };
    let codex = match cx_handle {
        Some(h) => h.join().unwrap_or_else(|_| {
            crate::model::ProviderQuota::error(crate::model::ProviderId::Codex, "Worker panicked")
        }),
        None => crate::model::ProviderQuota::loading(crate::model::ProviderId::Codex),
    };

    QuotaSnapshot {
        antigravity,
        codex,
        is_demo: false,
    }
}

/// Locate an executable in PATH or common user install locations on Windows.
pub fn find_executable(names: &[&str], extra_paths: &[PathBuf]) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    for candidate in extra_paths {
        if candidate.is_file() {
            return Some(candidate.clone());
        }
    }
    None
}

/// Build a Windows Command with CREATE_NO_WINDOW, handling .cmd/.bat wrappers cleanly.
pub fn build_hidden_command(exe: &Path, args: &[&str]) -> Command {
    let is_batch = exe
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
        .unwrap_or(false);

    let mut cmd = if is_batch {
        let mut c = Command::new("cmd.exe");
        c.arg("/D").arg("/C").arg(exe);
        c
    } else {
        Command::new(exe)
    };
    cmd.args(args);
    cmd.current_dir(std::env::temp_dir());
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            out.extend(std::iter::repeat('\\').take(backslashes * 2 + 1));
            out.push('"');
            backslashes = 0;
        } else {
            out.extend(std::iter::repeat('\\').take(backslashes));
            backslashes = 0;
            out.push(ch);
        }
    }
    out.extend(std::iter::repeat('\\').take(backslashes * 2));
    out.push('"');
    out
}

/// Run an `.exe` completely hidden inside a Win32 Job Object with `ActiveProcessLimit = 1`
/// and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, assigned BEFORE the process resumes from
/// `CREATE_SUSPENDED`.
///
/// This enforces at the Windows kernel level that the process can NEVER spawn detached
/// child processes (such as `agy`'s auto-updater or `git.exe`) that could trigger a
/// visible Windows Terminal / console window flash.
pub fn run_isolated_single_process(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<(u32, String, String), String> {
    let mut cmd_str = quote_win_arg(&exe.to_string_lossy());
    for a in args {
        cmd_str.push(' ');
        cmd_str.push_str(&quote_win_arg(a));
    }
    let mut cmd_wide: Vec<u16> = cmd_str.encode_utf16().chain(std::iter::once(0)).collect();
    let cwd_wide: Vec<u16> = std::env::temp_dir()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let nul_wide: Vec<u16> = "NUL".encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let job_raw = CreateJobObjectW(None, PCWSTR::null())
            .map_err(|e| format!("CreateJobObjectW failed: {}", e))?;
        let job = OwnedHandle(job_raw);

        let mut limit_info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limit_info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        limit_info.BasicLimitInformation.ActiveProcessLimit = 1;
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            &limit_info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .map_err(|e| format!("SetInformationJobObject failed: {}", e))?;

        let sa_inherit = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: BOOL(1),
        };

        let mut stdout_r_raw = HANDLE::default();
        let mut stdout_w_raw = HANDLE::default();
        CreatePipe(&mut stdout_r_raw, &mut stdout_w_raw, Some(&sa_inherit), 0)
            .map_err(|e| format!("CreatePipe(stdout) failed: {}", e))?;
        let stdout_r = OwnedHandle(stdout_r_raw);
        let stdout_w = OwnedHandle(stdout_w_raw);
        let _ = SetHandleInformation(stdout_r.0, HANDLE_FLAG_INHERIT.0, Default::default());

        let mut stderr_r_raw = HANDLE::default();
        let mut stderr_w_raw = HANDLE::default();
        CreatePipe(&mut stderr_r_raw, &mut stderr_w_raw, Some(&sa_inherit), 0)
            .map_err(|e| format!("CreatePipe(stderr) failed: {}", e))?;
        let stderr_r = OwnedHandle(stderr_r_raw);
        let stderr_w = OwnedHandle(stderr_w_raw);
        let _ = SetHandleInformation(stderr_r.0, HANDLE_FLAG_INHERIT.0, Default::default());

        let nul_in_raw = CreateFileW(
            PCWSTR(nul_wide.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            Some(&sa_inherit),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            HANDLE::default(),
        )
        .map_err(|e| format!("CreateFileW(NUL) failed: {}", e))?;
        let nul_in = OwnedHandle(nul_in_raw);

        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES,
            wShowWindow: 0, // SW_HIDE
            hStdInput: nul_in.0,
            hStdOutput: stdout_w.0,
            hStdError: stderr_w.0,
            ..Default::default()
        };

        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessW(
            PCWSTR::null(),
            PWSTR(cmd_wide.as_mut_ptr()),
            None,
            None,
            true,
            WIN_CREATE_NO_WINDOW | CREATE_SUSPENDED,
            None,
            PCWSTR(cwd_wide.as_ptr()),
            &si,
            &mut pi,
        )
        .map_err(|e| format!("CreateProcessW failed: {}", e))?;

        let proc_handle = OwnedHandle(pi.hProcess);
        let thread_handle = OwnedHandle(pi.hThread);

        // Close parent's copy of child write ends so readers see EOF cleanly on exit.
        drop(stdout_w);
        drop(stderr_w);
        drop(nul_in);

        if let Err(e) = AssignProcessToJobObject(job.0, proc_handle.0) {
            let _ = TerminateProcess(proc_handle.0, 1);
            return Err(format!("AssignProcessToJobObject failed: {}", e));
        }

        ResumeThread(thread_handle.0);

        // Drain stdout and stderr concurrently to avoid pipe deadlocks.
        let out_raw = stdout_r.0 .0 as isize;
        let err_raw = stderr_r.0 .0 as isize;
        let out_reader = std::thread::spawn(move || read_all_handle(HANDLE(out_raw as *mut _)));
        let err_reader = std::thread::spawn(move || read_all_handle(HANDLE(err_raw as *mut _)));

        let start = Instant::now();
        let mut timed_out = false;
        loop {
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                timed_out = true;
                let _ = TerminateProcess(proc_handle.0, 1);
                break;
            }
            let slice_ms = remaining.as_millis().min(200) as u32;
            if WaitForSingleObject(proc_handle.0, slice_ms) == WAIT_OBJECT_0 {
                break;
            }
        }

        let mut exit_code: u32 = 1;
        let _ = GetExitCodeProcess(proc_handle.0, &mut exit_code);

        // Close process & job so any lingering pipe writer ends immediately.
        drop(thread_handle);
        drop(proc_handle);
        drop(job);

        let stdout_bytes = out_reader.join().unwrap_or_default();
        let stderr_bytes = err_reader.join().unwrap_or_default();
        drop(stdout_r);
        drop(stderr_r);

        if timed_out {
            return Err("`agy usage` timed out".to_string());
        }

        Ok((
            exit_code,
            String::from_utf8_lossy(&stdout_bytes).trim().to_string(),
            String::from_utf8_lossy(&stderr_bytes).trim().to_string(),
        ))
    }
}

fn read_all_handle(handle: HANDLE) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut n: u32 = 0;
        let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut n), None) }.is_ok();
        if !ok || n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n as usize]);
        if out.len() > 4 * 1024 * 1024 {
            break;
        }
    }
    out
}
