//! One optional local audio link per installed Linux network profile.
use lalia::network_sync::voice::runner::{Runner, Wake};
use lalia_core::voice::{EndReason, Event};
use rustix::net::{
    self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType,
    sockopt::{Timeout, set_socket_timeout},
};
use std::{
    io,
    os::unix::net::UnixStream as Socket,
    time::{Duration, Instant},
};
use tokio::{net::UnixStream, task::JoinSet};

fn valid_name(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Default)]
pub(super) enum Launch {
    #[default]
    Idle,
    Disabled,
    Connecting(JoinSet<io::Result<Runner>>),
    Connected(Box<Runner>),
    Unavailable,
}

impl Launch {
    pub(super) fn disable(&mut self) {
        if let Self::Connected(runner) = self {
            let _ = runner.step(
                runner.call().generation(),
                Event::End(EndReason::RunnerClosed),
            );
        }
        *self = match self {
            Self::Idle | Self::Disabled => Self::Disabled,
            _ => Self::Unavailable,
        };
    }

    pub(super) fn decorate(&self, snapshot: &mut serde_json::Value) {
        snapshot["voice_runner"] = match self {
            Self::Idle | Self::Disabled => return,
            Self::Connecting(_) => "connecting",
            Self::Connected(_) => "connected",
            Self::Unavailable => "unavailable",
        }
        .into();
    }

    pub(super) fn start(&mut self) {
        if !matches!(self, Self::Idle) {
            return;
        }
        // No production helpers. Future Command spawns must env_remove
        // this name; mutating the process environment races Tokio threads.
        let Ok(name) = std::env::var("LALIA_VOICE") else {
            *self = Self::Disabled;
            return;
        };
        *self = Self::Unavailable;
        let Some(parent) = rustix::process::getppid() else {
            return;
        };
        if !valid_name(&name) {
            return;
        }
        let mut worker = JoinSet::new();
        let deadline = Instant::now() + Duration::from_secs(30);
        worker.spawn(async move {
            let control = connect(&name, "control", parent, deadline).await?;
            let media = connect(&name, "media", parent, deadline).await?;
            if std::env::var_os("LALIA_VOICE_PROBE").is_some_and(|v| v == "1") {
                eprintln!("Voice peer: authenticated runner on both lanes");
            }
            Ok(Runner::new(control, media))
        });
        *self = Self::Connecting(worker);
    }

    pub(super) async fn next(&mut self) -> Option<Wake> {
        match self {
            Self::Connected(runner) => match runner.wait().await {
                Ok(wake) => return Some(wake),
                Err(_) => self.disable(),
            },
            Self::Connecting(worker) => match worker.join_next().await {
                Some(Ok(Ok(runner))) => *self = Self::Connected(Box::new(runner)),
                _ => self.disable(),
            },
            _ => return std::future::pending().await,
        }
        None
    }
}

fn check_peer(socket: &UnixStream, parent: rustix::process::Pid, uid: u32) -> io::Result<()> {
    let credentials = socket.peer_cred()?;
    if credentials.uid() != uid || credentials.pid() != Some(parent.as_raw_nonzero().get()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

async fn connect(
    name: &str,
    lane: &str,
    parent: rustix::process::Pid,
    deadline: Instant,
) -> io::Result<UnixStream> {
    let address =
        SocketAddrUnix::new_abstract_name(format!("lalia.voice.{name}.{lane}").as_bytes())?;
    // A full Linux abstract-socket backlog returns EAGAIN on nonblocking
    // connect. Let the kernel queue us off the peer event loop instead.
    // A blocking task survives cancellation: also enforce the shared
    // deadline in the kernel, even if the runner stops dispatching.
    let socket = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let fd = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        set_socket_timeout(&fd, Timeout::Send, Some(remaining))?;
        net::connect(&fd, &address)?;
        Ok(Socket::from(fd))
    })
    .await??;
    socket.set_nonblocking(true)?;
    let stream = UnixStream::from_std(socket)?;
    check_peer(&stream, parent, rustix::process::geteuid().as_raw())?;
    if rustix::process::getppid() != Some(parent) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::{geteuid, getpid, getppid};
    use std::os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixListener},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn launch_names_are_exact_lowercase_hex() {
        let name = "0123456789abcdef0123456789abcdef";
        assert!(valid_name(name));
        for bad in [
            "",
            &name[1..],
            &format!("{name}0"),
            &name.to_uppercase(),
            &name.replace('f', "g"),
        ] {
            assert!(!valid_name(bad));
        }
    }

    #[tokio::test]
    async fn reject_wrong_uid_wrong_listener_and_elapsed_budget() {
        let uid = geteuid().as_raw();
        let (local, _other) = UnixStream::pair().unwrap();
        check_peer(&local, getpid(), uid).unwrap();
        assert_eq!(
            check_peer(&local, getpid(), uid ^ 1).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let name = hex::encode(rand::random::<[u8; 16]>());
        let address =
            SocketAddr::from_abstract_name(format!("lalia.voice.{name}.control")).unwrap();
        let listener = UnixListener::bind_addr(&address).unwrap();
        let parent = getppid().unwrap();
        assert_eq!(
            connect(&name, "control", parent, Instant::now())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        // The listener is on our own PID, not our parent's.
        let end = Instant::now() + Duration::from_secs(30);
        assert_eq!(
            connect(&name, "control", parent, end)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        let (mut refused, _) = listener.accept().unwrap();
        assert_eq!(std::io::Read::read(&mut refused, &mut [0]).unwrap(), 0);
    }

    #[tokio::test]
    async fn disable_or_loss_of_either_lane_closes_both_without_restarting() {
        for action in 0..4 {
            let (control, mut controls) = UnixStream::pair().unwrap();
            let (media, mut packets) = UnixStream::pair().unwrap();
            let mut worker = JoinSet::new();
            worker.spawn(async move { Ok(Runner::new(control, media)) });
            let mut launch = Launch::Connecting(worker);
            let mut snapshot = serde_json::json!({});
            launch.decorate(&mut snapshot);
            assert_eq!(snapshot["voice_runner"], "connecting");
            assert!(launch.next().await.is_none());
            launch.decorate(&mut snapshot);
            assert_eq!(snapshot["voice_runner"], "connected");
            match action {
                0 => launch.disable(),
                1 => controls.shutdown().await.unwrap(),
                2 => packets.shutdown().await.unwrap(),
                _ => controls.write_all(&[1]).await.unwrap(),
            }
            if action != 0 {
                let wake = launch.next().await.unwrap();
                let Launch::Connected(runner) = &mut launch else {
                    panic!()
                };
                assert!(runner.dispatch(wake, |_, _, _| false).is_err());
                launch.disable();
            }
            launch.start();
            launch.decorate(&mut snapshot);
            assert_eq!(snapshot["voice_runner"], "unavailable");
            for socket in [&mut controls, &mut packets] {
                assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
            }
        }
    }
}
