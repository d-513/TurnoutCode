//! One app per user and data folder: a second start shows the first one's window and exits.
//!
//! The first instance holds `<runtime_dir>/desktop.lock` and listens on `desktop.sock` next to it
//! (the node's runtime dir, so a dev app with its own `TURNOUT_HOME` is a separate instance).
//! Without a tray (GNOME without an extension) starting the app again is how its hidden window
//! comes back.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

pub enum Instance {
    /// This is the first: keep the value alive and call [`First::serve`].
    First(First),
    /// Another runs and was told (`show` or not); exit.
    Other,
}

pub struct First {
    _lock: Option<std::fs::File>,
    listener: Option<UnixListener>,
}

impl First {
    /// Accept other starts in a thread; `on_show` runs for each that asked for the window.
    pub fn serve(self, on_show: impl Fn() + Send + 'static) {
        let Some(listener) = self.listener else {
            return;
        };
        let lock = self._lock;
        std::thread::Builder::new()
            .name("single-instance".into())
            .spawn(move || {
                let _lock = lock;
                for stream in listener.incoming().flatten() {
                    let mut line = String::new();
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    if BufReader::new(&stream).read_line(&mut line).is_ok() && line.trim() == "show"
                    {
                        on_show();
                    }
                }
            })
            .ok();
    }
}

/// Claim `runtime_dir` for this app, or tell the one that has it (`show`: bring its window up).
pub fn claim(runtime_dir: &Path, show: bool) -> Instance {
    let lock_path = runtime_dir.join("desktop.lock");
    let sock = runtime_dir.join("desktop.sock");
    let opened = turnout_daemon::config::create_private_dir(runtime_dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
    });
    let file = match opened {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(error = %e, "no single-instance check");
            return Instance::First(First {
                _lock: None,
                listener: None,
            });
        }
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = std::fs::remove_file(&sock);
            let listener = UnixListener::bind(&sock)
                .map_err(|e| tracing::warn!(error = %e, "others can't reach this app"))
                .ok();
            Instance::First(First {
                _lock: Some(file),
                listener,
            })
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            // It may still be binding its socket.
            for _ in 0..30 {
                if let Ok(mut s) = UnixStream::connect(&sock) {
                    let _ = s.write_all(if show { b"show\n" } else { b"\n" });
                    return Instance::Other;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            tracing::warn!(
                "another Turnout Code holds {} but doesn't answer",
                lock_path.display()
            );
            Instance::Other
        }
        Err(std::fs::TryLockError::Error(e)) => {
            tracing::warn!(error = %e, "no single-instance check");
            Instance::First(First {
                _lock: None,
                listener: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn a_second_start_shows_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let Instance::First(first) = claim(dir.path(), true) else {
            panic!("nothing ran")
        };
        let shown = Arc::new(AtomicUsize::new(0));
        let s = shown.clone();
        first.serve(move || {
            s.fetch_add(1, Ordering::SeqCst);
        });
        assert!(matches!(claim(dir.path(), true), Instance::Other));
        // Started at login while it runs: stays quiet.
        assert!(matches!(claim(dir.path(), false), Instance::Other));
        for _ in 0..50 {
            if shown.load(Ordering::SeqCst) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(shown.load(Ordering::SeqCst), 1);
    }
}
