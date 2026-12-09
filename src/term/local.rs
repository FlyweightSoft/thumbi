//! A shell on this computer for the terminal view: the user's login shell
//! on a PTY, started in a folder with extra variables, and bridged to the
//! same two queues an SSH shell uses.

use std::path::PathBuf;

use crate::ssh::shell::Shell;

/// Start the user's login shell in `folder` with `variables` added to the
/// app's own environment.
#[cfg(unix)]
pub fn open(
    variables: Vec<(String, String)>,
    folder: Option<PathBuf>,
    cols: u16,
    rows: u16,
) -> Result<Shell, String> {
    use std::io::{Read as _, Write as _};
    use std::os::fd::AsRawFd as _;

    use alacritty_terminal::event::{OnResize as _, WindowSize};
    use alacritty_terminal::tty;
    use tokio::sync::mpsc::unbounded_channel;

    use crate::ssh::shell::{In, Out};

    let size = |cols: u16, rows: u16| WindowSize {
        num_lines: rows.max(1),
        num_cols: cols.max(1),
        cell_width: 8,
        cell_height: 16,
    };
    let mut options = tty::Options {
        working_directory: folder.filter(|f| f.is_dir()),
        ..Default::default()
    };
    options
        .env
        .insert("TERM".to_string(), "xterm-256color".to_string());
    options
        .env
        .insert("COLORTERM".to_string(), "truecolor".to_string());
    options.env.extend(variables);

    let mut pty =
        tty::new(&options, size(cols, rows), 0).map_err(|e| format!("Can't start a shell: {e}"))?;
    let mut reader = pty.file().try_clone().map_err(|e| e.to_string())?;
    let mut writer = pty.file().try_clone().map_err(|e| e.to_string())?;
    // The library leaves the PTY non-blocking for its own event loop; the
    // two threads here read and write it plainly.
    // SAFETY: `reader` is an open descriptor owned by this function.
    unsafe {
        let fd = reader.as_raw_fd();
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK);
        }
    }

    let (tx, mut input) = unbounded_channel::<In>();
    let (output, rx) = unbounded_channel::<Out>();
    std::thread::Builder::new()
        .name("local-shell-out".into())
        .spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    // (The PTY reports an error once the shell is gone.)
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if output.send(Out::Data(buf[..n].to_vec())).is_err() {
                            return;
                        }
                    }
                }
            }
            let _ = output.send(Out::Closed("The shell ended.".to_string()));
        })
        .map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("local-shell-in".into())
        .spawn(move || {
            // Ends when the terminal lets go of its sender; dropping the
            // PTY then hangs the shell up.
            while let Some(message) = input.blocking_recv() {
                match message {
                    In::Data(bytes) => {
                        if writer.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                    In::Resize(cols, rows) => pty.on_resize(size(cols, rows)),
                }
            }
            drop(pty);
        })
        .map_err(|e| e.to_string())?;
    Ok(Shell { tx, rx })
}

#[cfg(not(unix))]
pub fn open(
    _variables: Vec<(String, String)>,
    _folder: Option<PathBuf>,
    _cols: u16,
    _rows: u16,
) -> Result<Shell, String> {
    Err("The built-in local terminal isn't available on this system yet.".to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use crate::ssh::shell::{In, Out, Shell};

    /// Run a line in a shell and return everything it printed.
    fn run(shell: Shell, line: &str) -> String {
        let Shell { tx, mut rx } = shell;
        tx.send(In::Data(format!("{line}; exit\n").into_bytes()))
            .unwrap();
        let mut text = String::new();
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < limit {
            match rx.try_recv() {
                Ok(Out::Data(bytes)) => text.push_str(&String::from_utf8_lossy(&bytes)),
                Ok(Out::Closed(_)) => break,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        text
    }

    #[test]
    fn two_shells_keep_their_own_variables_and_folders() {
        let base = std::env::temp_dir().join(format!(
            "workspace-shell-test-{}",
            crate::workspaces::env::new_id()
        ));
        let (one, two) = (base.join("one"), base.join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let start = |token: &str, folder: &std::path::Path| {
            super::open(
                vec![
                    ("WS_TEST_TOKEN".to_string(), token.to_string()),
                    (
                        "AWS_CONFIG_FILE".to_string(),
                        format!("/private/{token}/aws/config"),
                    ),
                ],
                Some(folder.to_path_buf()),
                120,
                24,
            )
            .unwrap()
        };
        // Both running at once.
        let (a, b) = (start("alpha", &one), start("beta", &two));
        let line = "echo \"got:$WS_TEST_TOKEN:$AWS_CONFIG_FILE:${PWD##*/}\"";
        let (a, b) = (run(a, line), run(b, line));
        assert!(a.contains("got:alpha:/private/alpha/aws/config:one"), "{a}");
        assert!(b.contains("got:beta:/private/beta/aws/config:two"), "{b}");
        assert!(!a.contains("got:beta") && !b.contains("got:alpha"));
        std::fs::remove_dir_all(base).unwrap();
    }
}
