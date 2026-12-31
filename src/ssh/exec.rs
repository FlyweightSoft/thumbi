//! Commands run on a server without a terminal: one that is waited for, or
//! one that is followed line by line while something here is interested.

use std::sync::Arc;

use russh::ChannelMsg;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::Session;

/// What a command printed, and how it ended.
pub struct Output {
    pub out: Vec<u8>,
    pub err: Vec<u8>,
    pub code: Option<u32>,
}

/// A text as one shell word.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Run a command and collect what it prints.
pub async fn output(session: &Session, command: &str) -> Result<Output, String> {
    let mut channel = session
        .handle
        .channel_open_session()
        .await
        .map_err(|e| format!("Can't open a channel: {e}"))?;
    channel
        .exec(true, command)
        .await
        .map_err(|e| e.to_string())?;
    let mut output = Output {
        out: Vec::new(),
        err: Vec::new(),
        code: None,
    };
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Data { data }) => output.out.extend_from_slice(&data),
            Some(ChannelMsg::ExtendedData { data, .. }) => output.err.extend_from_slice(&data),
            Some(ChannelMsg::ExitStatus { exit_status }) => output.code = Some(exit_status),
            Some(ChannelMsg::Failure) => {
                return Err("The server won't run commands.".to_string());
            }
            Some(ChannelMsg::Close) | None => break,
            Some(_) => {}
        }
    }
    Ok(output)
}

/// What a command printed; its complaint if it failed.
pub async fn run(session: &Session, command: &str) -> Result<String, String> {
    let output = output(session, command).await?;
    if output.code == Some(0) {
        return Ok(String::from_utf8_lossy(&output.out).to_string());
    }
    Err(match String::from_utf8_lossy(&output.err).trim() {
        "" => "The command failed on the server.".to_string(),
        said => said.to_string(),
    })
}

/// Something a followed script did.
pub enum Followed {
    Line(String),
    /// It ended by itself; its complaint, if any.
    Ended(String),
}

/// The script run as a job that is stopped when our end of the channel
/// closes: without a terminal a server doesn't hang it up for us, and one
/// that prints nothing would run on forever.
fn guarded(script: &str) -> String {
    let guarded = format!(
        "exec 3<&0\n( {script}\n) 3<&- &\njob=$!\n\
         (read -r _ <&3; kill $job) >/dev/null 2>&1 &\nguard=$!\n\
         wait $job\nkill $guard 2>/dev/null"
    );
    // (The login shell may be fish or csh.)
    format!("exec sh -c {}", quote(&guarded))
}

/// Split whole lines off the front of `buf`.
fn take_lines(buf: &mut Vec<u8>, mut each: impl FnMut(String)) {
    let Some(last) = buf.iter().rposition(|b| *b == b'\n') else {
        return;
    };
    for line in buf[..last].split(|b| *b == b'\n') {
        each(String::from_utf8_lossy(line).trim_end_matches('\r').into());
    }
    buf.drain(..=last);
}

/// Run a `sh` script and hand on its lines as they come. Dropping the
/// receiver stops it on the server too. Call it on the tokio runtime.
pub fn follow(session: Arc<Session>, script: &str) -> UnboundedReceiver<Followed> {
    let (tx, rx) = unbounded_channel();
    let command = guarded(script);
    tokio::spawn(async move {
        let opened = async {
            let channel = session.handle.channel_open_session().await?;
            channel.exec(true, command).await?;
            Ok::<_, russh::Error>(channel)
        };
        let mut channel = match opened.await {
            Ok(channel) => channel,
            Err(e) => {
                let _ = tx.send(Followed::Ended(format!("Can't run a command: {e}")));
                return;
            }
        };
        let (mut buf, mut err) = (Vec::new(), Vec::new());
        loop {
            tokio::select! {
                _ = tx.closed() => break,
                msg = channel.wait() => match msg {
                    Some(ChannelMsg::Data { data }) => {
                        buf.extend_from_slice(&data);
                        take_lines(&mut buf, |line| {
                            let _ = tx.send(Followed::Line(line));
                        });
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        // (Only the last complaint is of interest.)
                        if err.len() > 4096 {
                            err.clear();
                        }
                        err.extend_from_slice(&data);
                    }
                    Some(ChannelMsg::Failure) => {
                        err = b"The server won't run commands.".to_vec();
                        break;
                    }
                    Some(ChannelMsg::Close) | None => break,
                    Some(_) => {}
                },
            }
        }
        let _ = channel.eof().await;
        let _ = channel.close().await;
        let _ = tx.send(Followed::Ended(
            String::from_utf8_lossy(&err).trim().to_string(),
        ));
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::{quote, take_lines};

    #[test]
    fn lines_wait_until_they_are_whole() {
        let mut buf = b"one\r\ntwo\nthr".to_vec();
        let mut lines = Vec::new();
        take_lines(&mut buf, |l| lines.push(l));
        assert_eq!(lines, ["one", "two"]);
        assert_eq!(buf, b"thr");
        buf.extend_from_slice(b"ee\n");
        take_lines(&mut buf, |l| lines.push(l));
        assert_eq!(lines.last().unwrap(), "three");
        assert!(buf.is_empty());
    }

    #[test]
    fn quotes_one_word() {
        assert_eq!(quote("it's"), "'it'\\''s'");
    }
}
