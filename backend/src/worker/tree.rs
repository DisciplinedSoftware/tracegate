//! The process tree of one command: started so that the worker can stop all of it, and only it.
//!
//! **Unix** (Linux, macOS). The command is the leader of a process group of its own; whatever it
//! starts joins that group unless it leaves it on purpose (`setsid`, `setpgid`). Stopping sends
//! SIGTERM to the group, waits up to three seconds for the command to end, then SIGKILL to the
//! group, so that children that outlive the shell, or ignore SIGTERM, are stopped too. The leader is
//! not reaped until the group has been signalled (`waitid` with `WNOWAIT` looks at it without
//! reaping), so the group id cannot have been given to another process meanwhile: only the tree
//! this worker started is signalled. A process that left the group is beyond reach, and a worker
//! that is killed outright (`kill -9`, power loss) leaves its command running.
//!
//! **Windows.** The command is created suspended, assigned to a job object that kills everything in
//! it when its last handle closes (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), and only then resumed, so
//! that it cannot start anything outside the job. If the job object cannot be set up the command is
//! not run at all. Stopping terminates the job; ending normally closes the job, which stops what the
//! command left running; a worker that dies outright closes it too, as the system releases its handles.
//!
//! Either way, a protected job never relies on this cleanup: whether its command had its effect is
//! settled by reconciliation, not by the worker having stopped it.

use std::io;
use std::process::{Child, Command, ExitStatus};
use std::time::Duration;

/// How long a stopped command gets to end by itself before it is killed.
pub const GRACE: Duration = Duration::from_secs(3);

pub struct Tree {
    child: Child,
    /// The leader has been reaped.
    reaped: bool,
    #[cfg(windows)]
    job: windows::Job,
}

/// How the command ended, as an exit code: 128 + the signal for a command killed by a signal.
pub fn exit_code(status: ExitStatus) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal as i64;
        }
    }
    status.code().unwrap_or(-1) as i64
}

impl Tree {
    /// Starts `shell_command` with the platform's shell, contained. `prepare` sets up directory,
    /// environment and output on the command before it is started.
    pub fn spawn(shell_command: &str, prepare: impl FnOnce(&mut Command)) -> io::Result<Tree> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let mut command = Command::new("sh");
            command.arg("-c").arg(shell_command);
            prepare(&mut command);
            command.process_group(0);
            Ok(Tree { child: command.spawn()?, reaped: false })
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut command = Command::new("cmd");
            // `/S /C "<command>"`: cmd takes everything between the outer quotes as it is written,
            // quotes inside included, instead of Rust's quoting of a single argument.
            command.raw_arg(format!("/D /S /C \"{shell_command}\""));
            prepare(&mut command);
            let job = windows::Job::new()?;
            command.creation_flags(windows::CREATE_SUSPENDED | windows::CREATE_NO_WINDOW);
            let mut child = command.spawn()?;
            if let Err(e) = job.adopt(&child) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(e.kind(), format!("the command could not be contained in a job object: {e}")));
            }
            Ok(Tree { child, reaped: false, job })
        }
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Whether the command has ended, without reaping it on Unix (its process group stays reserved).
    pub fn ended(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.reaped {
            return self.child.try_wait();
        }
        #[cfg(unix)]
        {
            unix::peek(self.child.id())
        }
        #[cfg(windows)]
        {
            self.child.try_wait()
        }
    }

    /// The command ended by itself: collect it. What it left running is left alone on Unix (as it
    /// always was); on Windows the job object is closed when the tree is dropped, which stops it.
    pub fn finish(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.reaped = true;
        Ok(status)
    }

    /// Stops the command and everything it started, then collects it.
    pub fn stop(&mut self) {
        #[cfg(unix)]
        {
            let pgid = self.child.id() as i32;
            if !self.reaped {
                unix::signal_group(pgid, libc::SIGTERM);
                let deadline = std::time::Instant::now() + GRACE;
                while std::time::Instant::now() < deadline && !matches!(self.ended(), Ok(Some(_))) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                // Whether or not the command ended, what it started may not have: the whole group,
                // still reserved by the unreaped leader, gets SIGKILL.
                unix::signal_group(pgid, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        self.job.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reaped = true;
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if !self.reaped {
            self.stop();
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::io;
    use std::process::ExitStatus;

    pub fn signal_group(pgid: i32, signal: i32) {
        if pgid > 0 {
            unsafe {
                libc::killpg(pgid, signal);
            }
        }
    }

    /// Looks at whether `pid` has ended, leaving it unreaped.
    pub fn peek(pid: u32) -> io::Result<Option<ExitStatus>> {
        use std::os::unix::process::ExitStatusExt;
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let r = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
        if r != 0 {
            let e = io::Error::last_os_error();
            return if e.kind() == io::ErrorKind::Interrupted { Ok(None) } else { Err(e) };
        }
        let (got, code, status) = unsafe { (info.si_pid(), info.si_code, info.si_status()) };
        if got == 0 {
            return Ok(None);
        }
        // Back to the form `wait` gives, which ExitStatus reads.
        let raw = match code {
            libc::CLD_EXITED => (status & 0xff) << 8,
            libc::CLD_KILLED => status & 0x7f,
            libc::CLD_DUMPED => (status & 0x7f) | 0x80,
            _ => (status & 0xff) << 8,
        };
        Ok(Some(ExitStatus::from_raw(raw)))
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    pub const CREATE_SUSPENDED: u32 = windows_sys::Win32::System::Threading::CREATE_SUSPENDED;
    pub const CREATE_NO_WINDOW: u32 = windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    /// A job object that kills its processes when its handle is closed.
    pub struct Job(HANDLE);

    // The handle is only used by the thread that owns the tree.
    unsafe impl Send for Job {}

    impl Job {
        pub fn new() -> io::Result<Job> {
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Job(handle);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        /// Puts a process created suspended into the job, then lets it run.
        pub fn adopt(&self, child: &Child) -> io::Result<()> {
            if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) } == 0 {
                return Err(io::Error::last_os_error());
            }
            resume_threads(child.id())
        }

        pub fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    /// Resumes the threads of a process that was created suspended (that is its main thread).
    fn resume_threads(pid: u32) -> io::Result<()> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = 0;
        let mut more = unsafe { Thread32First(snapshot, &mut entry) } != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if !thread.is_null() {
                    unsafe {
                        ResumeThread(thread);
                        CloseHandle(thread);
                    }
                    resumed += 1;
                }
            }
            more = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
        }
        unsafe {
            CloseHandle(snapshot);
        }
        if resumed == 0 {
            return Err(io::Error::other("the main thread of the command was not found to resume it"));
        }
        Ok(())
    }
}
