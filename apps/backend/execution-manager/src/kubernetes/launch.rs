//! Places one run in its own user, PID, mount, IPC, UTS and network namespaces
//! inside the slot's gVisor sandbox, then becomes that run's executor.
//!
//! The run sees a private `/tmp`, its own `/proc`, a loopback-only network and
//! one bind-mounted socket directory. A nested user namespace makes the run an
//! unprivileged UID whose mounts are locked. Must run before any thread exists,
//! because it forks.

use std::io;

pub const ARGUMENT: &str = "--launch-run";
pub const RUN_SOCKET_DIRECTORY: &str = "/run/flow-like";
pub const EXECUTOR: &str = "/app/executor";

/// Exit codes of the namespace init, so the supervisor can name the failed stage.
pub mod stage {
    pub const PARENT_GONE: i32 = 120;
    pub const MOUNTS: i32 = 121;
    pub const NETWORK: i32 = 122;
    pub const IDENTITY: i32 = 123;
    pub const EXEC: i32 = 124;
    pub const SETUP: i32 = 125;
}

#[cfg(target_os = "linux")]
pub fn launch(socket_directory: &str, tmp_mb: u64) -> io::Result<std::convert::Infallible> {
    linux::launch(socket_directory, tmp_mb)
}

#[cfg(not(target_os = "linux"))]
pub fn launch(_socket_directory: &str, _tmp_mb: u64) -> io::Result<std::convert::Infallible> {
    Err(io::Error::other("Run namespaces require Linux"))
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{EXECUTOR, RUN_SOCKET_DIRECTORY, stage};
    use std::{
        ffi::{CString, c_void},
        io,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        ptr,
    };

    fn check(result: libc::c_int) -> io::Result<()> {
        if result == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn c(value: &str) -> io::Result<CString> {
        CString::new(value).map_err(|_| io::Error::other("Path contains NUL"))
    }

    fn mount(
        source: &str,
        target: &str,
        kind: Option<&str>,
        flags: libc::c_ulong,
        data: Option<&str>,
    ) -> io::Result<()> {
        let (source, target) = (c(source)?, c(target)?);
        let kind = kind.map(c).transpose()?;
        let data = data.map(c).transpose()?;
        check(unsafe {
            libc::mount(
                source.as_ptr(),
                target.as_ptr(),
                kind.as_ref().map_or(ptr::null(), |kind| kind.as_ptr()),
                flags,
                data.as_ref()
                    .map_or(ptr::null(), |data| data.as_ptr().cast::<c_void>()),
            )
        })
    }

    /// Maps exactly one ID: `inside` in the new namespace is `outside` in its parent.
    fn map_identity(
        inside_uid: u32,
        outside_uid: u32,
        inside_gid: u32,
        outside_gid: u32,
    ) -> io::Result<()> {
        std::fs::write("/proc/self/setgroups", "deny")?;
        std::fs::write(
            "/proc/self/uid_map",
            format!("{inside_uid} {outside_uid} 1"),
        )?;
        std::fs::write(
            "/proc/self/gid_map",
            format!("{inside_gid} {outside_gid} 1"),
        )
    }

    #[repr(C)]
    struct LinkRequest {
        header: libc::nlmsghdr,
        family: u8,
        padding: u8,
        kind: u16,
        index: i32,
        flags: u32,
        change: u32,
    }

    /// gVisor rejects `SIOCSIFFLAGS`, so the loopback link comes up over netlink.
    fn loopback_up() -> io::Result<()> {
        let index = match unsafe { libc::if_nametoindex(c"lo".as_ptr()) } {
            0 => 1,
            index => index as i32,
        };
        let socket = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                libc::NETLINK_ROUTE,
            )
        };
        if socket < 0 {
            return Err(io::Error::last_os_error());
        }
        let socket = unsafe { OwnedFd::from_raw_fd(socket) };
        let request = LinkRequest {
            header: libc::nlmsghdr {
                nlmsg_len: std::mem::size_of::<LinkRequest>() as u32,
                nlmsg_type: libc::RTM_NEWLINK,
                nlmsg_flags: (libc::NLM_F_REQUEST | libc::NLM_F_ACK) as u16,
                nlmsg_seq: 1,
                nlmsg_pid: 0,
            },
            family: libc::AF_UNSPEC as u8,
            padding: 0,
            kind: 0,
            index,
            flags: libc::IFF_UP as u32,
            change: libc::IFF_UP as u32,
        };
        let sent = unsafe {
            libc::send(
                socket.as_raw_fd(),
                (&request as *const LinkRequest).cast::<c_void>(),
                std::mem::size_of::<LinkRequest>(),
                0,
            )
        };
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut reply = [0_u8; 1024];
        let received = unsafe {
            libc::recv(
                socket.as_raw_fd(),
                reply.as_mut_ptr().cast::<c_void>(),
                reply.len(),
                0,
            )
        };
        let header = std::mem::size_of::<libc::nlmsghdr>();
        if received < (header + 4) as isize {
            return Err(io::Error::other("Short netlink acknowledgement"));
        }
        let kind = u16::from_ne_bytes([reply[4], reply[5]]);
        let code = i32::from_ne_bytes(reply[header..header + 4].try_into().expect("four bytes"));
        if kind != libc::NLMSG_ERROR as u16 || code != 0 {
            return Err(io::Error::from_raw_os_error(-code));
        }
        Ok(())
    }

    fn prepare_filesystem(socket_directory: &str, tmp_mb: u64) -> io::Result<()> {
        mount("none", "/", None, libc::MS_REC | libc::MS_PRIVATE, None)?;
        let quiet = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
        mount("proc", "/proc", Some("proc"), quiet, None)?;
        mount(
            "tmpfs",
            "/run",
            Some("tmpfs"),
            quiet,
            Some("size=1m,mode=755"),
        )?;
        std::fs::create_dir(RUN_SOCKET_DIRECTORY)?;
        mount(
            socket_directory,
            RUN_SOCKET_DIRECTORY,
            None,
            libc::MS_BIND,
            None,
        )?;
        // Mounted last: it hides the Pod's /tmp, where every run's socket lives.
        mount(
            "tmpfs",
            "/tmp",
            Some("tmpfs"),
            quiet,
            Some(&format!("size={tmp_mb}m,mode=1777")),
        )
    }

    /// The run's UID owns nothing it could use to undo its mounts or reach
    /// another run: a fresh user and mount namespace lock everything above.
    fn become_run_user(uid: u32, gid: u32) -> io::Result<()> {
        check(unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) })?;
        map_identity(uid, 0, gid, 0)?;
        for capability in 0..=63 {
            unsafe { libc::prctl(libc::PR_CAPBSET_DROP, capability, 0, 0, 0) };
        }
        Ok(())
    }

    fn exec_executor() -> io::Error {
        let program = c(EXECUTOR).expect("static path");
        let arguments = [program.clone(), c"--once".into(), c"warm".into()];
        let mut pointers: Vec<*const libc::c_char> =
            arguments.iter().map(|value| value.as_ptr()).collect();
        pointers.push(ptr::null());
        unsafe { libc::execv(program.as_ptr(), pointers.as_ptr()) };
        io::Error::last_os_error()
    }

    /// Namespace init (PID 1): dies with the launcher, prepares the run, execs.
    fn init(parent_alive: OwnedFd, socket_directory: &str, tmp_mb: u64, uid: u32, gid: u32) -> ! {
        unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) };
        // The launcher holds the pipe's write end; EOF means it is already gone.
        let mut poll = libc::pollfd {
            fd: parent_alive.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut poll, 1, 0) } != 0 {
            unsafe { libc::_exit(stage::PARENT_GONE) };
        }
        drop(parent_alive);
        if prepare_filesystem(socket_directory, tmp_mb).is_err() {
            unsafe { libc::_exit(stage::MOUNTS) };
        }
        if loopback_up().is_err() {
            unsafe { libc::_exit(stage::NETWORK) };
        }
        let _ = unsafe { libc::sethostname(c"flow-run".as_ptr(), 8) };
        if become_run_user(uid, gid).is_err() {
            unsafe { libc::_exit(stage::IDENTITY) };
        }
        let _ = exec_executor();
        unsafe { libc::_exit(stage::EXEC) }
    }

    pub fn launch(socket_directory: &str, tmp_mb: u64) -> io::Result<std::convert::Infallible> {
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        check(unsafe {
            libc::unshare(
                libc::CLONE_NEWUSER
                    | libc::CLONE_NEWNS
                    | libc::CLONE_NEWPID
                    | libc::CLONE_NEWIPC
                    | libc::CLONE_NEWUTS
                    | libc::CLONE_NEWNET,
            )
        })?;
        map_identity(0, uid, 0, gid)?;
        let mut pipe = [0; 2];
        check(unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC) })?;
        let (read, write) =
            unsafe { (OwnedFd::from_raw_fd(pipe[0]), OwnedFd::from_raw_fd(pipe[1])) };
        match unsafe { libc::fork() } {
            -1 => Err(io::Error::last_os_error()),
            0 => {
                drop(write);
                init(read, socket_directory, tmp_mb, uid, gid)
            }
            child => {
                drop(read);
                // The run owns stdin and stdout; EOF must follow its lifetime.
                let null =
                    unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
                if null >= 0 {
                    unsafe {
                        libc::dup2(null, 0);
                        libc::dup2(null, 1);
                        libc::close(null);
                    }
                }
                let mut status = 0;
                loop {
                    if unsafe { libc::waitpid(child, &mut status, 0) } == child {
                        break;
                    }
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
                drop(write);
                let code = if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status)
                } else {
                    128 + libc::WTERMSIG(status)
                };
                std::process::exit(code)
            }
        }
    }
}
