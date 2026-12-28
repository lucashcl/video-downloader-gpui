use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::timeout;

use super::*;

#[tokio::test]
#[ignore = "requer yt-dlp e ffmpeg no PATH"]
async fn downloads_mp4_and_mp3_with_a_real_yt_dlp_process() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let folder = temporary.path().join("vídeos % testes");
    let data = temporary.path().join("data");
    let config = temporary.path().join("config");
    let fixture = make_clip(&temporary.path().join("fixture.mp4"))?;

    let server = TcpListener::bind("127.0.0.1:0").await?;
    let address = server.local_addr()?;
    let blocked = Arc::new(AtomicBool::new(true));
    let requested = Arc::new(Notify::new());
    let accept = tokio::spawn(serve(server, fixture, blocked.clone(), requested.clone()));

    let (requests, pending) = mpsc::channel(8);
    let (updates, mut snapshots) = watch::channel(Arc::new(Snapshot::default()));
    let (stop, shutdown) = oneshot::channel();
    let database = Store::open_at(&data, &config, folder.clone())?;
    let worker = tokio::spawn(async move { run(database, pending, &updates, shutdown, 1).await });
    let slow_url = format!("http://{address}/slow.mp4");
    let regular_url = format!("http://{address}/fixture.mp4");

    requests
        .send(Request::SaveSettings(Settings {
            output_folder: folder.clone(),
            concurrent_fragments: 3,
            auto_update: false,
            default_format: Format::Video,
            default_quality: crate::model::DefaultQuality::Ask,
        }))
        .await?;
    requests
        .send(Request::Enqueue(slow_url.clone(), Format::Video.into()))
        .await?;
    timeout(Duration::from_secs(15), requested.notified()).await?;
    requests
        .send(Request::Enqueue(regular_url.clone(), Format::Audio.into()))
        .await?;
    let queued = wait_until(&mut snapshots, |snapshot| snapshot.active.len() == 2).await?;
    assert!(matches!(queued.active[0].status, Status::Running));
    assert!(matches!(queued.active[1].status, Status::Pending));

    let id = queued.active[0].id;
    requests.send(Request::Cancel(id)).await?;
    let history = wait_until(&mut snapshots, |snapshot| snapshot.history.len() == 2).await?;
    let Status::Completed(audio) = &history.history[0].status else {
        bail!("Falha no MP3: {:?}", history.history[0].status);
    };
    assert_eq!(audio.extension().and_then(|ext| ext.to_str()), Some("mp3"));
    assert!(matches!(history.history[1].status, Status::Cancelled));

    blocked.store(false, Ordering::Relaxed);
    requests.send(Request::Retry(id)).await?;
    let done = wait_until(&mut snapshots, |snapshot| {
        snapshot
            .history
            .iter()
            .any(|job| job.id == id && !matches!(job.status, Status::Cancelled))
    })
    .await?;
    let video = done
        .history
        .iter()
        .find(|job| job.id == id)
        .context("MP4 ausente.")?;
    let Status::Completed(video) = &video.status else {
        bail!("Falha no MP4: {:?}", video.status);
    };
    assert_eq!(video.extension().and_then(|ext| ext.to_str()), Some("mp4"));
    assert!(std::fs::metadata(video)?.len() > 0);

    requests.send(Request::Preview(regular_url.clone())).await?;
    let preview = wait_until(&mut snapshots, |snapshot| {
        matches!(
            snapshot.preview,
            Some((_, Preview::Ready(_) | Preview::Failed(_)))
        )
    })
    .await?;
    assert!(
        matches!(preview.preview, Some((_, Preview::Ready(_)))),
        "{:?}",
        preview.preview
    );

    let _ = stop.send(());
    timeout(Duration::from_secs(10), worker).await???;
    let (store, settings) = Store::open_at(&data, &config, folder)?;
    assert_eq!(settings.concurrent_fragments, 3);
    assert_eq!(store.history(25, crate::model::Filter::All, "")?.0.len(), 2);
    assert!(store.metadata(&regular_url)?.is_some());
    accept.abort();
    Ok(())
}

fn make_clip(fixture: &std::path::Path) -> Result<Arc<[u8]>> {
    let status = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=size=32x32:rate=10",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=44100",
            "-t",
            "1",
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
        ])
        .arg(fixture)
        .status()
        .context("Não foi possível executar o ffmpeg.")?;
    ensure!(status.success(), "O ffmpeg não gerou o clipe de teste.");
    Ok(std::fs::read(fixture)?.into())
}

async fn wait_until(
    snapshots: &mut watch::Receiver<Arc<Snapshot>>,
    predicate: impl Fn(&Snapshot) -> bool,
) -> Result<Arc<Snapshot>> {
    let result = timeout(
        Duration::from_secs(30),
        snapshots.wait_for(|snapshot| predicate(snapshot)),
    )
    .await
    .context("A fila não chegou ao estado esperado.")??;
    Ok(Arc::clone(&result))
}

async fn serve(
    server: TcpListener,
    fixture: Arc<[u8]>,
    blocked: Arc<AtomicBool>,
    requested: Arc<Notify>,
) -> Result<()> {
    while let Ok((stream, _)) = server.accept().await {
        let fixture = fixture.clone();
        let blocked = blocked.clone();
        let requested = requested.clone();
        tokio::spawn(async move {
            let _ = respond(stream, &fixture, &blocked, &requested).await;
        });
    }
    Ok(())
}

async fn respond(
    mut stream: TcpStream,
    fixture: &[u8],
    blocked: &AtomicBool,
    requested: &Notify,
) -> Result<()> {
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let head = line.starts_with("HEAD ");
    let slow = line.contains(" /slow.mp4 ");
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
    }

    if slow && blocked.load(Ordering::Relaxed) {
        requested.notify_one();
        // Wait for the cancelled client to close its connection.
        line.clear();
        reader.read_line(&mut line).await?;
        return Ok(());
    }
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        fixture.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    if !head {
        stream.write_all(fixture).await?;
    }
    Ok(())
}
