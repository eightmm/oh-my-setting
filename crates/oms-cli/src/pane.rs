//! The side pane in tmux. Pi draws it and sends whole frames over a socket; this
//! end only shows them and reports its size, so it never polls anything.
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::Path,
};
use tokio::signal::unix::{SignalKind, signal};

pub async fn show(socket: &Path) -> std::io::Result<()> {
    let stream = UnixStream::connect(socket)?;
    let mut frames = stream.try_clone()?;
    let (closed, mut ended) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut out = std::io::stdout();
        let mut chunk = [0; 16 * 1024];
        let mut shown = out.write_all(b"\x1b[?25l");
        while shown.is_ok() {
            match frames.read(&mut chunk) {
                // Pi is gone or wants no pane any more.
                Ok(0) | Err(_) => break,
                Ok(n) => shown = out.write_all(&chunk[..n]).and_then(|()| out.flush()),
            }
        }
        let _ = closed.send(());
    });
    let mut resized = signal(SignalKind::window_change())?;
    loop {
        let size = rustix::termios::tcgetwinsize(std::io::stdout())?;
        writeln!(&stream, "{} {}", size.ws_col, size.ws_row)?;
        tokio::select! {
            _ = resized.recv() => {}
            _ = &mut ended => return Ok(()),
        }
    }
}
