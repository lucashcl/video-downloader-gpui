use std::collections::hash_map::RandomState;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use directories::ProjectDirs;
use tempfile::NamedTempFile;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader as AsyncBufReader};
use tokio::sync::watch;

#[cfg(windows)]
const APP_MUTEX: &str = "dev.lucashcl.VideoDownloaderRust";
const LOCK_FILE: &str = "app.lock";
const IPC_FILE: &str = "instance.ipc";
const MAX_IPC_LINE_BYTES: u64 = 128;
const IPC_TIMEOUT: Duration = Duration::from_secs(1);
const NOTIFY_ATTEMPTS: usize = 6;
const NOTIFY_RETRY_DELAY: Duration = Duration::from_millis(50);

pub enum InstanceOutcome {
    Primary(InstanceGuard),
    SignaledExisting,
}

pub struct ActivationServer {
    listener: TcpListener,
    token: String,
}

impl ActivationServer {
    pub async fn serve(self, activations: watch::Sender<u64>) {
        let Ok(listener) = tokio::net::TcpListener::from_std(self.listener) else {
            return;
        };
        let expected = format!("activate {}", self.token);
        loop {
            let Ok((stream, _peer)) = listener.accept().await else {
                break;
            };
            if handle_connection(stream, &expected).await {
                activations.send_modify(|count| *count = count.wrapping_add(1));
            }
        }
    }
}

async fn handle_connection(stream: tokio::net::TcpStream, expected: &str) -> bool {
    let Ok(result) = tokio::time::timeout(IPC_TIMEOUT, async move {
        let (reader, mut writer) = stream.into_split();
        let mut line = String::new();
        let mut bounded = AsyncBufReader::new(reader.take(MAX_IPC_LINE_BYTES));
        let Ok(read) = bounded.read_line(&mut line).await else {
            return false;
        };
        if read == 0 || line.trim() != expected {
            return false;
        }
        let _ = writer.write_all(b"ok\n").await;
        let _ = writer.flush().await;
        true
    })
    .await
    else {
        return false;
    };
    result
}

pub struct InstanceGuard {
    _lock: File,
    #[cfg(windows)]
    _mutex: Option<single_instance::SingleInstance>,
    ipc_path: PathBuf,
    activation: Option<ActivationServer>,
}

impl InstanceGuard {
    pub fn take_activation_server(&mut self) -> Option<ActivationServer> {
        self.activation.take()
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.ipc_path);
    }
}

pub fn acquire() -> Result<InstanceOutcome> {
    let dirs = ProjectDirs::from("dev", "lucashcl", "VideoDownloaderRust")
        .context("Não foi possível localizar as pastas do aplicativo.")?;
    acquire_at(dirs.data_local_dir(), true)
}

fn acquire_at(data_dir: &Path, use_system_mutex: bool) -> Result<InstanceOutcome> {
    fs::create_dir_all(data_dir)?;
    let ipc_path = data_dir.join(IPC_FILE);

    #[cfg(windows)]
    let mutex = if use_system_mutex {
        let instance = single_instance::SingleInstance::new(APP_MUTEX)
            .context("Não foi possível criar o mutex de instância única.")?;
        if !instance.is_single() {
            let _ = notify_existing(&ipc_path);
            return Ok(InstanceOutcome::SignaledExisting);
        }
        Some(instance)
    } else {
        None
    };

    #[cfg(not(windows))]
    let _ = use_system_mutex;

    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join(LOCK_FILE))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let _ = notify_existing(&ipc_path);
            return Ok(InstanceOutcome::SignaledExisting);
        }
        Err(TryLockError::Error(error)) => {
            return Err(error).context("Não foi possível travar a instância do aplicativo.");
        }
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .context("Não foi possível abrir o canal local de ativação.")?;
    listener
        .set_nonblocking(true)
        .context("Não foi possível configurar o canal local de ativação.")?;
    let port = listener.local_addr()?.port();
    let token = generate_token();
    write_ipc_file(data_dir, &ipc_path, port, &token)?;

    Ok(InstanceOutcome::Primary(InstanceGuard {
        _lock: lock,
        #[cfg(windows)]
        _mutex: mutex,
        ipc_path,
        activation: Some(ActivationServer { listener, token }),
    }))
}

fn generate_token() -> String {
    let part = || {
        let state = RandomState::new();
        let mut hasher = state.build_hasher();
        hasher.write_u32(std::process::id());
        hasher.finish()
    };
    format!("{:016x}{:016x}", part(), part())
}

fn write_ipc_file(data_dir: &Path, ipc_path: &Path, port: u16, token: &str) -> Result<()> {
    let mut temp = NamedTempFile::new_in(data_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    writeln!(temp, "{port} {token}")?;
    temp.as_file().sync_all()?;
    temp.persist(ipc_path)
        .map_err(|error| error.error)
        .context("Não foi possível gravar o arquivo de ativação.")?;
    Ok(())
}

fn notify_existing(ipc_path: &Path) -> bool {
    for attempt in 0..NOTIFY_ATTEMPTS {
        if let Some((port, token)) = read_ipc_file(ipc_path)
            && send_activation(port, &token)
        {
            return true;
        }
        if attempt + 1 < NOTIFY_ATTEMPTS {
            thread::sleep(NOTIFY_RETRY_DELAY);
        }
    }
    false
}

fn read_ipc_file(ipc_path: &Path) -> Option<(u16, String)> {
    let contents = fs::read_to_string(ipc_path).ok()?;
    let mut parts = contents.split_whitespace();
    let port = parts.next()?.parse::<u16>().ok()?;
    let token = parts.next()?.to_owned();
    if token.is_empty() || parts.next().is_some() {
        return None;
    }
    Some((port, token))
}

fn send_activation(port: u16, token: &str) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, IPC_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(IPC_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IPC_TIMEOUT));
    if writeln!(stream, "activate {token}").is_err() || stream.flush().is_err() {
        return false;
    }
    let mut reply = String::new();
    let mut reader = BufReader::new(stream);
    reader
        .read_line(&mut reply)
        .is_ok_and(|bytes| bytes > 0 && reply.trim() == "ok")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn secondary_instance_signals_primary_and_invalid_token_is_ignored() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let InstanceOutcome::Primary(mut guard) = acquire_at(temp.path(), false)? else {
            anyhow::bail!("primeira instância deveria ser primária");
        };
        let server = guard
            .take_activation_server()
            .context("servidor de ativação ausente")?;
        let (tx, mut rx) = watch::channel(0_u64);
        let server_task = tokio::spawn(server.serve(tx));

        let (port, _token) =
            read_ipc_file(&temp.path().join(IPC_FILE)).context("ipc file ausente")?;
        let invalid =
            tokio::task::spawn_blocking(move || send_activation(port, "token-invalido")).await?;
        assert!(!invalid);
        assert_eq!(*rx.borrow(), 0);

        let dir = temp.path().to_path_buf();
        let second = tokio::task::spawn_blocking(move || acquire_at(&dir, false)).await??;
        assert!(matches!(second, InstanceOutcome::SignaledExisting));

        tokio::time::timeout(Duration::from_secs(2), rx.changed()).await??;
        assert_eq!(*rx.borrow_and_update(), 1);

        server_task.abort();
        drop(guard);
        assert!(!temp.path().join(IPC_FILE).exists());

        let reopened = acquire_at(temp.path(), false)?;
        assert!(matches!(reopened, InstanceOutcome::Primary(_)));
        Ok(())
    }
}
