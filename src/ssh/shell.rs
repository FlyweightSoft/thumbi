//! An interactive shell on a server: a PTY channel whose bytes go to and
//! from the terminal view over two queues.

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use russh::ChannelMsg;

use super::Session;

/// What the terminal sends to the shell.
pub enum In {
    Data(Vec<u8>),
    /// The view's new size in columns and rows.
    Resize(u16, u16),
}

/// What the shell sends to the terminal.
pub enum Out {
    Data(Vec<u8>),
    /// The shell ended; why, in a line.
    Closed(String),
}

/// The terminal's end of a running shell. Dropping `tx` closes the shell.
pub struct Shell {
    pub tx: UnboundedSender<In>,
    pub rx: UnboundedReceiver<Out>,
}

/// Start the user's login shell in a `cols` × `rows` terminal. Runs on the
/// tokio runtime.
pub async fn open(session: &Session, cols: u16, rows: u16) -> Result<Shell, String> {
    let mut channel = session
        .handle
        .channel_open_session()
        .await
        .map_err(|e| format!("Can't open a shell: {e}"))?;
    channel
        .request_pty(
            false,
            "xterm-256color",
            u32::from(cols),
            u32::from(rows),
            0,
            0,
            &[],
        )
        .await
        .map_err(|e| format!("The server refused a terminal: {e}"))?;
    channel
        .request_shell(true)
        .await
        .map_err(|e| format!("The server refused a shell: {e}"))?;

    let (tx, mut input) = unbounded_channel::<In>();
    let (output, rx) = unbounded_channel::<Out>();
    tokio::spawn(async move {
        let mut status = None;
        let why = loop {
            tokio::select! {
                msg = channel.wait() => match msg {
                    Some(ChannelMsg::Data { data }) => {
                        if output.send(Out::Data(data.to_vec())).is_err() {
                            break None;
                        }
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        if output.send(Out::Data(data.to_vec())).is_err() {
                            break None;
                        }
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => status = Some(exit_status),
                    Some(ChannelMsg::Close) | None => {
                        break Some(match status {
                            Some(0) | None => "Session ended.".to_string(),
                            Some(code) => format!("Session ended (exit status {code})."),
                        });
                    }
                    Some(_) => {}
                },
                cmd = input.recv() => match cmd {
                    Some(In::Data(bytes)) => {
                        if channel.data(&bytes[..]).await.is_err() {
                            break Some("Connection lost.".to_string());
                        }
                    }
                    Some(In::Resize(cols, rows)) => {
                        let _ = channel
                            .window_change(u32::from(cols), u32::from(rows), 0, 0)
                            .await;
                    }
                    // The view is gone.
                    None => break None,
                },
            }
        };
        let _ = channel.close().await;
        if let Some(why) = why {
            let _ = output.send(Out::Closed(why));
        }
    });
    Ok(Shell { tx, rx })
}
