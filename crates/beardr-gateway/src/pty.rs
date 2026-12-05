use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::AsRawFd,
    process::Stdio,
};

use nix::{
    fcntl::{fcntl, FcntlArg, OFlag},
    libc,
    pty::{openpty, Winsize},
    unistd::setsid,
};
use tokio::{
    io::unix::AsyncFd,
    process::{Child, Command},
};

use crate::host::Herdr;

pub struct Pty(AsyncFd<File>);

impl Pty {
    pub fn spawn(
        herdr: &Herdr,
        terminal_id: &str,
        cols: u16,
        rows: u16,
        takeover: bool,
    ) -> io::Result<(Self, Child)> {
        let open = openpty(Some(&size(cols, rows)), None)?;
        let master = File::from(open.master);
        fcntl(&master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
        cloexec(&master)?;
        cloexec(&open.slave)?;
        let slave = File::from(open.slave);
        let mut command = Command::new(&herdr.binary);
        command
            .args(["terminal", "attach", terminal_id])
            .env("HERDR_SOCKET_PATH", &herdr.socket)
            .env_remove("HERDR_SESSION")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave))
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if takeover {
            command.arg("--takeover");
        }
        // Only async-signal-safe syscalls run in the forked child before exec.
        unsafe {
            command.pre_exec(|| {
                setsid()?;
                if libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        // This File owns the nonblocking descriptor and never changes it while registered.
        let pty = Self(
            unsafe { AsyncFd::register(master) }
                .map_err(|error| io::Error::other(error.to_string()))?,
        );
        Ok((pty, command.spawn()?))
    }

    pub async fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let mut ready = self.0.readable().await?;
            if let Ok(result) = ready.try_io(|fd| fd.get_ref().read(buf)) {
                return match result {
                    Err(err) if err.raw_os_error() == Some(libc::EIO) => Ok(0), // Linux PTY EOF
                    other => other,
                };
            }
        }
    }

    pub async fn write(&self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let mut ready = self.0.writable().await?;
            if let Ok(result) = ready.try_io(|fd| fd.get_ref().write(data)) {
                let count = result?;
                if count == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                data = &data[count..];
            }
        }
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let size = size(cols, rows);
        let result = unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCSWINSZ, &size) };
        if result == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

fn size(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn cloexec(fd: &impl std::os::fd::AsFd) -> io::Result<()> {
    fcntl(fd, FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC))?;
    Ok(())
}
