use std::io;
use std::process::{Child, Command};
use std::sync::Mutex;

#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

#[cfg(windows)]
/// The desktop owns the job handle. Closing the window closes the handle, even
/// if a child is busy encoding media or waiting for the USB driver.
#[derive(Default)]
pub(super) struct ProcessJob(Mutex<Option<OwnedHandle>>);

#[cfg(windows)]
impl ProcessJob {
    pub(super) fn spawn(&self, command: &mut Command) -> io::Result<Child> {
        let mut job = self.0.lock().expect("desktop process job lock");
        if job.is_none() {
            *job = Some(create()?);
        }
        let job = job.as_ref().expect("initialized process job");
        let mut child = command.spawn()?;
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0 {
            let error = io::Error::last_os_error();
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
        Ok(child)
    }
}

#[cfg(windows)]
fn create() -> io::Result<OwnedHandle> {
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// The desktop owns a pidfd for every child. Closing the window kills the
/// children that still run, even if one is busy encoding media. A pidfd
/// always names the same process, so a reused process ID is never signaled.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct ProcessJob(Mutex<Vec<std::os::fd::OwnedFd>>);

#[cfg(target_os = "linux")]
impl ProcessJob {
    pub(super) fn spawn(&self, command: &mut Command) -> io::Result<Child> {
        use std::os::fd::FromRawFd;

        let mut children = self.0.lock().expect("desktop process job lock");
        // A pidfd turns readable once its process has ended.
        children.retain(|child| !ended(child));
        let child = command.spawn()?;
        // SAFETY: pidfd_open takes a process ID and flags and returns a new
        // descriptor or -1.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id(), 0) };
        match i32::try_from(fd) {
            // SAFETY: the kernel returned a new descriptor that nothing owns.
            Ok(fd) if fd >= 0 => children.push(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }),
            // Kernels before 5.3 have no pidfd. The child still ends on its
            // own when its pipes to the desktop close.
            _ => log::debug!(
                "Could not track a child process. {}",
                io::Error::last_os_error()
            ),
        }
        Ok(child)
    }
}

#[cfg(target_os = "linux")]
fn ended(child: &std::os::fd::OwnedFd) -> bool {
    use std::os::fd::AsRawFd;

    let mut poll = libc::pollfd {
        fd: child.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd and no wait.
    unsafe { libc::poll(&mut poll, 1, 0) > 0 }
}

#[cfg(target_os = "linux")]
impl Drop for ProcessJob {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;

        let children = self.0.get_mut().unwrap_or_else(|error| error.into_inner());
        for child in children.drain(..) {
            // SAFETY: the pidfd is open. An ended process makes the call fail.
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    child.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                );
            }
        }
    }
}
