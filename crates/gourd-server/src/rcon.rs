//! Remote console (the Source RCON protocol that official servers speak too).
use crate::net::{NetEvent, NetShared};
use anyhow::{Result, ensure};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

const RESPONSE: i32 = 0;
const COMMAND: i32 = 2;
const LOGIN: i32 = 3;
/// Largest text in one packet, both ways.
const MAX_TEXT: usize = 4096;

pub async fn listen(listener: TcpListener, shared: Arc<NetShared>) {
    loop {
        let (s, addr) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                // such as too many open files, which passes
                tracing::warn!("remote console: accept failed: {e}");
                sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        if !shared.throttle.lock().unwrap().allow(addr.ip(), shared.config.connections_per_address, std::time::Instant::now()) {
            continue;
        }
        let shared = shared.clone();
        tokio::spawn(async move {
            if let Err(e) = session(s, &shared).await {
                tracing::debug!("remote console {addr}: {e:#}");
            }
        });
    }
}

async fn session(mut s: TcpStream, shared: &NetShared) -> Result<()> {
    let (id, kind, password) = timeout(Duration::from_secs(10), read(&mut s)).await??;
    let right = kind == LOGIN && same(&password, shared.config.rcon_password.as_bytes());
    if !right {
        // slows down guessing
        sleep(Duration::from_secs(1)).await;
        return write(&mut s, -1, COMMAND, b"").await;
    }
    write(&mut s, id, COMMAND, b"").await?;
    loop {
        let (id, kind, text) = read(&mut s).await?;
        if kind != COMMAND {
            write(&mut s, id, RESPONSE, format!("Unknown request {kind:x}").as_bytes()).await?;
            continue;
        }
        let (reply, answer) = oneshot::channel();
        shared.events.send(NetEvent::Remote { line: String::from_utf8_lossy(&text).into_owned(), reply })?;
        let text = answer.await?;
        let mut rest = text.trim_end().as_bytes();
        loop {
            let (part, more) = rest.split_at(rest.len().min(MAX_TEXT));
            write(&mut s, id, RESPONSE, part).await?;
            rest = more;
            if rest.is_empty() {
                break;
            }
        }
    }
}

/// Compares without telling through timing where the difference is.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

async fn read(s: &mut TcpStream) -> Result<(i32, i32, Vec<u8>)> {
    let len = s.read_i32_le().await? as usize;
    ensure!((10..=MAX_TEXT + 10).contains(&len), "bad packet length");
    let (id, kind) = (s.read_i32_le().await?, s.read_i32_le().await?);
    let mut text = vec![0; len - 8];
    s.read_exact(&mut text).await?;
    let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
    text.truncate(end);
    Ok((id, kind, text))
}
async fn write(s: &mut TcpStream, id: i32, kind: i32, text: &[u8]) -> Result<()> {
    let mut out = (text.len() as i32 + 10).to_le_bytes().to_vec();
    out.extend(id.to_le_bytes());
    out.extend(kind.to_le_bytes());
    out.extend(text);
    out.extend([0, 0]);
    Ok(s.write_all(&out).await?)
}
