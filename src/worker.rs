#[cfg(all(test, unix))]
mod integration_tests;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gpui_kit::RenderImage;

use anyhow::{Context, Result, bail, ensure};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use crate::instance::ActivationServer;
use crate::media::{self, Update};
use crate::model::{
    Choice, DefaultQuality, Download, FileState, Filter, Format, Metadata, Preview, Settings,
    Status, now, video_url, youtube_thumbnail,
};
use crate::store::Store;
use crate::tools::{self, Job, ToolsStatus};

const QUEUE_LIMIT: usize = 64;
const PAGE_SIZE: usize = 25;

type Thumbnails = BTreeMap<String, Option<Arc<RenderImage>>>;

#[derive(Clone, Default)]
pub struct Snapshot {
    pub settings: Option<Settings>,
    pub active: Arc<[Download]>,
    /// Downloads finalizados que atendem ao filtro, do mais recente ao mais antigo.
    pub history: Arc<[Download]>,
    /// Quantos itens finalizados foram pedidos; cresce com `Request::LoadMore`.
    pub limit: usize,
    pub more: bool,
    pub filter: Filter,
    pub query: String,
    /// Deslocamento do horário local em relação ao UTC, em segundos.
    pub utc_offset: i64,
    /// Quantos finalizados existem: (todos, concluídos, com erro), sem filtro nem busca.
    pub history_counts: (usize, usize, usize),
    pub preview: Option<(String, Preview)>,
    thumbnails: Arc<Thumbnails>,
    pub notice: Option<String>,
    /// Identificador monotônico da última mensagem em `notice`.
    pub notice_id: u64,
    /// Quantos pedidos de salvar configurações já foram processados.
    pub saves: u64,
    /// Erro do último salvamento, mostrado em Configurações.
    pub save_error: Option<String>,
    pub stopped: bool,
    pub tools: ToolsStatus,
}

impl Snapshot {
    fn new(settings: Settings) -> Self {
        Self {
            settings: Some(settings),
            limit: PAGE_SIZE,
            ..Self::default()
        }
    }

    fn set_notice(&mut self, message: impl Into<String>) {
        self.notice = Some(message.into());
        self.notice_id = self.notice_id.wrapping_add(1);
    }

    pub fn thumbnail(&self, url: Option<&str>) -> Option<Arc<RenderImage>> {
        self.thumbnails.get(url?)?.clone()
    }

    /// Imagens em `self` que deixaram de estar presentes (ou foram substituídas) em `next`.
    pub fn removed_thumbnails(&self, next: &Self) -> Vec<Arc<RenderImage>> {
        if Arc::ptr_eq(&self.thumbnails, &next.thumbnails) {
            return Vec::new();
        }
        self.thumbnails
            .iter()
            .filter_map(|(url, image)| {
                let image = image.as_ref()?;
                let kept = next
                    .thumbnails
                    .get(url)
                    .and_then(Option::as_ref)
                    .is_some_and(|other| Arc::ptr_eq(image, other));
                (!kept).then(|| Arc::clone(image))
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
pub enum Request {
    Enqueue(String, Choice),
    Preview(String),
    Cancel(i64),
    Retry(i64),
    OpenFolder(i64),
    Remove {
        id: i64,
        delete_file: bool,
    },
    /// Carrega mais itens finalizados.
    LoadMore,
    /// Troca o filtro e a busca da lista, voltando ao primeiro bloco.
    Filter(Filter, String),
    /// Apaga os registros finalizados, sem tocar nos arquivos.
    ClearHistory,
    SaveSettings(Settings),
    InstallTools,
    CheckToolUpdates,
}

const DOWNLOAD_SLOTS: usize = 4;

pub struct Backend {
    pub requests: mpsc::Sender<Request>,
    pub updates: watch::Receiver<Arc<Snapshot>>,
    pub activations: watch::Receiver<u64>,
    shutdown: oneshot::Sender<()>,
    thread: JoinHandle<()>,
}

impl Backend {
    pub fn start(activation: Option<ActivationServer>) -> Result<Self> {
        let (requests, pending) = mpsc::channel(32);
        let (state, updates) = watch::channel(Arc::new(Snapshot::default()));
        let (activation_tx, activations) = watch::channel(0_u64);
        let (shutdown, stop) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("download-worker".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .context("Não foi possível iniciar a fila.")
                    .and_then(|runtime| {
                        let _activation_task =
                            activation.map(|server| runtime.spawn(server.serve(activation_tx)));
                        let database =
                            Store::open().context("Não foi possível abrir os dados do port.")?;
                        runtime.block_on(run(database, pending, &state, stop, DOWNLOAD_SLOTS))
                    });
                if let Err(error) = result {
                    state.send_modify(|snapshot| {
                        let snapshot = Arc::make_mut(snapshot);
                        snapshot.set_notice(format!("{error:#}"));
                        snapshot.stopped = true;
                    });
                }
            })?;
        Ok(Self {
            requests,
            updates,
            activations,
            shutdown,
            thread,
        })
    }

    pub fn shutdown(self) {
        let _ = self.shutdown.send(());
        if self.thread.join().is_err() {
            eprintln!("O serviço de downloads terminou inesperadamente.");
        }
    }
}

enum Event {
    Thumbnail(String, Option<Arc<RenderImage>>),
    Finished(i64, Result<Option<PathBuf>>),
    Preview(String, String, Result<Metadata>),
    Tools(tools::Outcome),
}

struct Queue {
    download_slots: usize,
    store: Store,
    http: reqwest::Client,
    settings: Settings,
    jobs: BTreeMap<i64, Download>,
    running: BTreeMap<i64, Option<oneshot::Sender<()>>>,
    preview_cancel: Option<oneshot::Sender<()>>,
    thumbnail_tasks: BTreeSet<String>,
    progress: mpsc::Sender<(i64, Update)>,
    download_tasks: JoinSet<Event>,
    background_tasks: JoinSet<Event>,
    snapshot: Snapshot,
    active_dirty: bool,
    tools_busy: bool,
    tools_progress: mpsc::Sender<String>,
    staged_update: bool,
}

async fn run(
    (store, settings): (Store, Settings),
    mut requests: mpsc::Receiver<Request>,
    updates: &watch::Sender<Arc<Snapshot>>,
    mut stop: oneshot::Receiver<()>,
    download_slots: usize,
) -> Result<()> {
    let (progress, mut inbox) = mpsc::channel(64);
    let (tools_progress, mut tools_inbox) = mpsc::channel(16);
    let mut queue = Queue {
        download_slots,
        store,
        http: media::http_client()?,
        settings: settings.clone(),
        jobs: BTreeMap::new(),
        running: BTreeMap::new(),
        preview_cancel: None,
        thumbnail_tasks: BTreeSet::new(),
        progress,
        download_tasks: JoinSet::new(),
        background_tasks: JoinSet::new(),
        snapshot: Snapshot::new(settings),
        active_dirty: false,
        tools_busy: false,
        tools_progress,
        staged_update: false,
    };
    queue.load_history(true).await?;
    queue.load_thumbnails();
    queue.publish(updates);

    let mut refresh: Option<Pin<Box<tokio::time::Sleep>>> = None;
    let mut tools_check = tokio::time::interval(tools::CHECK_INTERVAL);
    tools_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let result = loop {
        tokio::select! {
            _ = &mut stop => break Ok(()),
            request = requests.recv() => {
                let Some(request) = request else { break Ok(()); };
                queue.snapshot.notice = None;
                if let Err(error) = queue.request(request).await {
                    queue.snapshot.set_notice(format!("{error:#}"));
                }
            },
            Some((id, update)) = inbox.recv() => {
                let metadata_changed = matches!(update, Update::Metadata(_));
                if queue.update_job(id, update) && refresh.is_none() {
                    refresh = Some(Box::pin(tokio::time::sleep(Duration::from_millis(125))));
                }
                if metadata_changed {
                    queue.load_thumbnails();
                }
                continue;
            },
            Some(result) = queue.download_tasks.join_next() => {
                // Apply the final title even if the task finished before the progress tick.
                while let Ok((id, update)) = inbox.try_recv() {
                    queue.update_job(id, update);
                }
                if let Err(error) = queue.handle_task_result(result, "Uma tarefa de download foi interrompida.").await {
                    break Err(error);
                }
            },
            Some(result) = queue.background_tasks.join_next() => {
                if let Err(error) = queue.handle_task_result(result, "Uma tarefa em segundo plano foi interrompida.").await {
                    break Err(error);
                }
            },
            _ = tools_check.tick() => queue.start_tools(Job::Detect {
                auto_update: queue.settings.auto_update,
            }),
            Some(text) = tools_inbox.recv() => {
                if queue.tools_busy {
                    queue.snapshot.tools.busy = Some(text);
                    if refresh.is_none() {
                        refresh = Some(Box::pin(tokio::time::sleep(Duration::from_millis(125))));
                    }
                }
                continue;
            },
            () = async {
                if let Some(timer) = refresh.as_mut() {
                    timer.await;
                }
            }, if refresh.is_some() => {
                queue.publish(updates);
                refresh = None;
                continue;
            }
        }
        if let Err(error) = queue.start_pending() {
            queue
                .snapshot
                .set_notice(format!("Não foi possível iniciar a fila. {error:#}"));
        }
        queue.load_thumbnails();
        queue.publish(updates);
        refresh = None;
    };

    queue.shutdown(result).await
}

impl Queue {
    async fn handle_task_result(
        &mut self,
        result: std::result::Result<Event, tokio::task::JoinError>,
        interrupted: &'static str,
    ) -> Result<()> {
        let event = result
            .context(interrupted)
            .context("Não foi possível atualizar a fila.")?;
        self.finish(event)
            .await
            .context("Não foi possível atualizar a fila.")
    }

    async fn shutdown(mut self, mut result: Result<()>) -> Result<()> {
        for cancel in self.running.values_mut().filter_map(Option::take) {
            let _ = cancel.send(());
        }
        if let Some(cancel) = self.preview_cancel.take() {
            let _ = cancel.send(());
        }
        // Abort non-critical tasks (tools download, thumbnails, preview) so shutdown does not hang.
        self.background_tasks.abort_all();
        while let Some(event) = self.download_tasks.join_next().await {
            if let Ok(Event::Finished(id, download)) = event
                && let Err(error) = self.persist_result(id, download)
                && result.is_ok()
            {
                result = Err(error);
            }
        }
        result
    }

    fn publish(&mut self, updates: &watch::Sender<Arc<Snapshot>>) {
        if self.active_dirty {
            self.snapshot.active = self.jobs.values().cloned().collect();
            self.active_dirty = false;
        }
        updates.send_replace(Arc::new(self.snapshot.clone()));
    }

    fn load_thumbnails(&mut self) {
        let preview = match &self.snapshot.preview {
            Some((_, Preview::Ready(metadata))) => metadata.thumbnail_url.as_deref(),
            _ => None,
        };
        let desired: Vec<&str> = preview
            .into_iter()
            .chain(
                self.jobs
                    .values()
                    .chain(self.snapshot.history.iter())
                    .filter_map(|item| item.thumbnail_url.as_deref()),
            )
            .collect();
        let desired_set: BTreeSet<&str> = desired.iter().copied().collect();

        let has_removals = self
            .snapshot
            .thumbnails
            .keys()
            .any(|url| !desired_set.contains(url.as_str()));
        let mut available_slots = 4usize.saturating_sub(self.thumbnail_tasks.len());
        let mut to_fetch = Vec::new();
        for url in desired {
            if available_slots == 0 {
                break;
            }
            if self.snapshot.thumbnails.contains_key(url)
                || self.thumbnail_tasks.contains(url)
                || to_fetch.iter().any(|queued: &String| queued == url)
            {
                continue;
            }
            to_fetch.push(url.to_owned());
            available_slots -= 1;
        }
        if !has_removals && to_fetch.is_empty() {
            return;
        }

        let thumbnails = Arc::make_mut(&mut self.snapshot.thumbnails);
        if has_removals {
            thumbnails.retain(|url, _| desired_set.contains(url.as_str()));
        }
        for url in to_fetch {
            self.thumbnail_tasks.insert(url.clone());
            thumbnails.insert(url.clone(), None);
            let http = self.http.clone();
            self.background_tasks.spawn(async move {
                let image = crate::thumbnail::load(&http, &url).await.ok();
                Event::Thumbnail(url, image)
            });
        }
    }

    async fn load_history(&mut self, refresh_counts: bool) -> Result<()> {
        let (mut items, more) = self.store.history(
            self.snapshot.limit,
            self.snapshot.filter,
            &self.snapshot.query,
        )?;
        let paths: Vec<(usize, PathBuf)> = items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| match &item.status {
                Status::Completed(path) => Some((index, path.clone())),
                _ => None,
            })
            .collect();
        if !paths.is_empty() {
            let states = tokio::task::spawn_blocking(move || {
                paths
                    .into_iter()
                    .map(|(index, path)| {
                        let state = match std::fs::metadata(path) {
                            Ok(file) => FileState::Present(file.len()),
                            Err(error) if error.kind() == ErrorKind::NotFound => FileState::Missing,
                            Err(_) => FileState::Unknown,
                        };
                        (index, state)
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .context("A verificação de arquivos do histórico foi interrompida.")?;
            for (index, state) in states {
                if let Some(item) = items.get_mut(index) {
                    item.file = state;
                }
            }
        }
        self.snapshot.history = items.into();
        self.snapshot.more = more;
        if refresh_counts {
            self.snapshot.utc_offset = self.store.utc_offset()?;
            self.snapshot.history_counts = self.store.history_counts()?;
        }
        Ok(())
    }

    async fn request(&mut self, request: Request) -> Result<()> {
        match request {
            Request::Enqueue(url, choice) => self.enqueue(&url, choice),
            Request::Preview(url) => self.preview(url),
            Request::Retry(id) => self.retry(id).await,
            Request::Cancel(id) => self.cancel(id).await,
            Request::OpenFolder(id) => self.open_folder(id).await,
            Request::Remove { id, delete_file } => self.remove(id, delete_file).await,
            Request::LoadMore => {
                if self.snapshot.more {
                    self.snapshot.limit += PAGE_SIZE;
                    self.load_history(false).await?;
                }
                Ok(())
            }
            Request::Filter(filter, query) => {
                self.snapshot.filter = filter;
                self.snapshot.query = query;
                self.snapshot.limit = PAGE_SIZE;
                self.load_history(false).await
            }
            Request::ClearHistory => {
                let removed = self.store.clear_history()?;
                self.snapshot.limit = PAGE_SIZE;
                self.load_history(true).await?;
                self.snapshot.set_notice(match removed {
                    0 => "O histórico já estava vazio.".into(),
                    1 => "1 registro removido do histórico.".into(),
                    _ => format!("{removed} registros removidos do histórico."),
                });
                Ok(())
            }
            Request::InstallTools => {
                ensure!(!self.tools_busy, "Aguarde a operação em andamento.");
                self.start_tools(Job::Install);
                Ok(())
            }
            Request::CheckToolUpdates => {
                ensure!(!self.tools_busy, "Aguarde a operação em andamento.");
                self.start_tools(Job::CheckNow);
                Ok(())
            }
            Request::SaveSettings(settings) => {
                self.snapshot.saves += 1;
                match self.store.save_settings(&settings) {
                    Ok(()) => {
                        self.snapshot.save_error = None;
                        self.snapshot.settings = Some(settings.clone());
                        self.settings = settings;
                    }
                    // Reported next to the settings; the previous values stay in effect.
                    Err(error) => self.snapshot.save_error = Some(format!("{error:#}")),
                }
                Ok(())
            }
        }
    }

    fn start_tools(&mut self, job: Job) {
        if self.tools_busy {
            return;
        }
        self.tools_busy = true;
        self.snapshot.tools.busy = Some("Verificando ferramentas…".into());
        let progress = self.tools_progress.clone();
        self.background_tasks.spawn(async move {
            Event::Tools(
                tools::run(job, |text| {
                    let _ = progress.try_send(text);
                })
                .await,
            )
        });
    }

    /// Troca o `yt-dlp` quando nenhum processo dele está em uso.
    fn apply_staged_update(&mut self) {
        if !self.staged_update || !self.running.is_empty() || self.preview_cancel.is_some() {
            return;
        }
        match tools::apply_staged() {
            Ok(true) => {
                self.staged_update = false;
                self.snapshot.tools.message = Some("yt-dlp atualizado.".into());
                self.start_tools(Job::Detect { auto_update: false });
            }
            Ok(false) => {}
            Err(error) => {
                self.staged_update = false;
                self.snapshot.tools.message = Some(format!("{error:#}"));
            }
        }
    }

    fn enqueue(&mut self, raw: &str, choice: Choice) -> Result<()> {
        let format = choice.format;
        let url = video_url(raw)?;
        let url = url.as_str();
        self.check_queue(url, format)?;
        let metadata = self.store.metadata(url)?;
        let mut item = Download {
            id: 0,
            url: url.into(),
            format,
            folder: self.settings.output_folder.as_path().into(),
            title: metadata.as_ref().map(|metadata| metadata.title.clone()),
            duration: metadata.as_ref().and_then(|metadata| metadata.duration),
            thumbnail_url: metadata
                .and_then(|metadata| metadata.thumbnail_url)
                .or_else(|| youtube_thumbnail(url)),
            status: Status::Pending,
            progress: 0,
            created_at: Some(now()),
            finished_at: None,
            speed: None,
            eta: None,
            file: FileState::Unknown,
            max_height: choice.max_height.filter(|_| format == Format::Video),
            subtitles: choice.subtitles && format == Format::Video,
            height: None,
        };
        item.id = self.store.insert(&item)?;
        self.jobs.insert(item.id, item);
        self.active_dirty = true;
        Ok(())
    }

    fn check_queue(&self, url: &str, format: Format) -> Result<()> {
        ensure!(self.jobs.len() < QUEUE_LIMIT, "A fila está cheia.");
        ensure!(
            !self
                .jobs
                .values()
                .any(|item| item.url.as_ref() == url && item.format == format),
            "Esse link já está na fila para o mesmo formato."
        );
        Ok(())
    }

    async fn retry(&mut self, id: i64) -> Result<()> {
        let mut item = self.store.find(id)?.context("Download não encontrado.")?;
        let retryable = match &item.status {
            Status::Failed(_) | Status::Cancelled => true,
            // A completed download can be fetched again once its file is gone.
            Status::Completed(path) => tokio::fs::symlink_metadata(path)
                .await
                .is_err_and(|error| error.kind() == ErrorKind::NotFound),
            _ => false,
        };
        if !retryable {
            bail!(
                "Só é possível baixar de novo um download que falhou, foi cancelado ou cujo \
                 arquivo não existe mais."
            );
        }
        self.check_queue(&item.url, item.format)?;
        item.status = Status::Pending;
        item.progress = 0;
        item.finished_at = None;
        item.created_at = Some(now());
        self.store.update(&item)?;
        self.jobs.insert(id, item);
        self.active_dirty = true;
        self.load_history(true).await
    }

    async fn cancel(&mut self, id: i64) -> Result<()> {
        if let Some(item) = self.jobs.get_mut(&id) {
            if let Some(cancel) = self.running.get_mut(&id) {
                if let Some(cancel) = cancel.take() {
                    let _ = cancel.send(());
                    item.status = Status::Cancelling;
                    self.active_dirty = true;
                }
            } else {
                let mut item = item.clone();
                item.status = Status::Cancelled;
                item.finished_at = Some(now());
                self.store.update(&item)?;
                self.jobs.remove(&id);
                self.active_dirty = true;
                self.load_history(true).await?;
            }
        }
        Ok(())
    }

    fn start_pending(&mut self) -> Result<()> {
        let mut started = Vec::new();
        for item in self.jobs.values() {
            if self.running.len() + started.len() >= self.download_slots {
                break;
            }
            if !matches!(item.status, Status::Pending) {
                continue;
            }
            let mut job = item.clone();
            job.status = Status::Running;
            started.push(job);
        }
        if started.is_empty() {
            return Ok(());
        }
        self.store.update_batch(&started)?;
        self.active_dirty = true;
        let concurrent_fragments = self.settings.concurrent_fragments;
        for job in started {
            if let Some(item) = self.jobs.get_mut(&job.id) {
                item.status = Status::Running;
            }
            let (cancel, cancelled) = oneshot::channel();
            self.running.insert(job.id, Some(cancel));
            let progress = self.progress.clone();
            self.download_tasks.spawn(async move {
                let result = media::download(
                    &job,
                    concurrent_fragments,
                    |update| {
                        let _ = progress.try_send((job.id, update));
                    },
                    async {
                        let _ = cancelled.await;
                    },
                )
                .await;
                Event::Finished(job.id, result)
            });
        }
        Ok(())
    }

    fn preview(&mut self, raw: String) -> Result<()> {
        let url = video_url(&raw)?;
        if matches!(&self.snapshot.preview, Some((key, Preview::Loading)) if *key == raw) {
            return Ok(());
        }
        // A newer link replaces the pending lookup; its late result is ignored in `finish`.
        if let Some(cancel) = self.preview_cancel.take() {
            let _ = cancel.send(());
        }
        // "Perguntar" needs the list of resolutions, which only yt-dlp gives.
        let formats = self.settings.default_quality == DefaultQuality::Ask;
        let cached = self
            .store
            .metadata(url.as_str())?
            .filter(|info| !formats || info.qualities.is_some());
        if let Some(mut info) = cached {
            info.thumbnail_url = info
                .thumbnail_url
                .or_else(|| youtube_thumbnail(url.as_str()));
            self.snapshot.preview = Some((raw, Preview::Ready(info)));
        } else {
            self.snapshot.preview = Some((raw.clone(), Preview::Loading));
            let (cancel, cancelled) = oneshot::channel();
            self.preview_cancel = Some(cancel);
            let http = self.http.clone();
            self.background_tasks.spawn(async move {
                let info = media::metadata(&http, &url, formats, cancelled).await;
                Event::Preview(raw, url.into(), info)
            });
        }
        Ok(())
    }

    fn update_job(&mut self, id: i64, update: Update) -> bool {
        let Some(item) = self.jobs.get_mut(&id) else {
            return false;
        };
        if !matches!(item.status, Status::Running) {
            return false;
        }
        match update {
            Update::Metadata(info) => {
                item.title = Some(info.title);
                item.duration = info.duration.or(item.duration);
                item.height = info.height.or(item.height);
                if info.thumbnail_url.is_some() {
                    item.thumbnail_url = info.thumbnail_url;
                }
            }
            Update::Progress(progress) => {
                let changed = item.speed != progress.speed || item.eta != progress.eta;
                item.speed = progress.speed;
                item.eta = progress.eta;
                // yt-dlp may reset its percentage between audio and video streams.
                let Some(percent) = progress.percent.map(|percent| percent.min(99)) else {
                    return changed;
                };
                if percent <= item.progress {
                    return changed;
                }
                item.progress = percent;
            }
        }
        self.active_dirty = true;
        true
    }

    async fn finish(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Thumbnail(url, image) => {
                self.thumbnail_tasks.remove(&url);
                if let Some(slot) = Arc::make_mut(&mut self.snapshot.thumbnails).get_mut(&url) {
                    *slot = image;
                }
            }
            Event::Finished(id, result) => {
                self.persist_result(id, result)?;
                self.load_history(true).await?;
                self.apply_staged_update();
            }
            Event::Tools(outcome) => {
                self.tools_busy = false;
                self.staged_update |= outcome.staged;
                // Tool messages belong to Settings › Ferramentas, not to the global notice.
                self.snapshot.tools = outcome.status;
                self.apply_staged_update();
            }
            Event::Preview(raw, url, result) => {
                let current = self
                    .snapshot
                    .preview
                    .as_ref()
                    .is_some_and(|(key, _)| *key == raw);
                if current {
                    self.preview_cancel = None;
                }
                let preview = match result {
                    Ok(mut info) => {
                        info.thumbnail_url = info.thumbnail_url.or_else(|| youtube_thumbnail(&url));
                        for item in self
                            .jobs
                            .values_mut()
                            .filter(|item| item.url.as_ref() == url)
                        {
                            if item.thumbnail_url.is_none() {
                                item.thumbnail_url.clone_from(&info.thumbnail_url);
                                self.active_dirty = true;
                            }
                        }
                        if let Err(error) = self.store.save_metadata(&url, &info) {
                            self.snapshot
                                .set_notice(format!("Não foi possível salvar o cache. {error:#}"));
                        }
                        if info.thumbnail_url.is_some()
                            && self.snapshot.history.iter().any(|item| {
                                item.url.as_ref() == url && item.thumbnail_url.is_none()
                            })
                        {
                            self.load_history(false).await?;
                        }
                        Preview::Ready(info)
                    }
                    Err(error) => Preview::Failed(format!("{error:#}")),
                };
                if current {
                    self.snapshot.preview = Some((raw, preview));
                }
                self.apply_staged_update();
            }
        }
        Ok(())
    }

    fn persist_result(&mut self, id: i64, result: Result<Option<PathBuf>>) -> Result<()> {
        self.running.remove(&id);
        if let Some(mut item) = self.jobs.remove(&id) {
            self.active_dirty = true;
            item.status = match result {
                Ok(Some(path)) => Status::Completed(path),
                Ok(None) => Status::Cancelled,
                Err(error) => Status::Failed(format!("{error:#}")),
            };
            item.finished_at = Some(now());
            item.speed = None;
            item.eta = None;
            self.store.update(&item)?;
        }
        Ok(())
    }

    async fn open_folder(&mut self, id: i64) -> Result<()> {
        let item = self.store.find(id)?.context("Download não encontrado.")?;
        let Status::Completed(path) = item.status else {
            bail!("Download incompleto.");
        };
        let path = match media::checked_output(&item.folder, &path, id, item.format).await {
            Ok(path) => path,
            Err(error) => {
                // Show "Arquivo não encontrado" on the card if it was moved or deleted.
                self.load_history(false).await?;
                return Err(error);
            }
        };
        let folder = path.parent().context("Pasta de saída inválida.")?;
        open::that_detached(folder).context("Não foi possível abrir a pasta.")
    }

    async fn remove(&mut self, id: i64, delete_file: bool) -> Result<()> {
        let item = self.store.find(id)?.context("Download não encontrado.")?;
        ensure!(
            !item.status.is_active(),
            "Cancele o download antes de remover."
        );
        if delete_file && let Status::Completed(path) = item.status {
            match tokio::fs::symlink_metadata(&path).await {
                Ok(_) => {
                    let path = media::checked_output(&item.folder, &path, id, item.format).await?;
                    tokio::fs::remove_file(path)
                        .await
                        .context("Não foi possível apagar o arquivo.")?;
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("Não foi possível localizar o arquivo."),
            }
        }
        self.store.remove(id)?;
        self.load_history(true).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_id_increments_even_for_identical_messages() {
        let mut snapshot = Snapshot::default();
        assert_eq!(snapshot.notice_id, 0);

        snapshot.set_notice("A fila está cheia.");
        let first_id = snapshot.notice_id;
        assert_eq!(snapshot.notice.as_deref(), Some("A fila está cheia."));
        assert_ne!(first_id, 0);

        snapshot.set_notice("A fila está cheia.");
        assert_ne!(snapshot.notice_id, first_id);
    }

    #[test]
    fn removed_thumbnails_fast_paths_shared_arc_and_detects_evictions() {
        let frame = image::Frame::new(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([0, 0, 0, 255]),
        ));
        let kept = Arc::new(RenderImage::new(vec![frame.clone()]));
        let evicted = Arc::new(RenderImage::new(vec![frame]));

        let mut prev = Snapshot::default();
        {
            let map = Arc::make_mut(&mut prev.thumbnails);
            map.insert(
                "https://example.org/kept.jpg".into(),
                Some(Arc::clone(&kept)),
            );
            map.insert(
                "https://example.org/evicted.jpg".into(),
                Some(Arc::clone(&evicted)),
            );
            map.insert("https://example.org/loading.jpg".into(), None);
        }

        // Identical Arc pointer -> O(1) empty result.
        let same = prev.clone();
        assert!(prev.removed_thumbnails(&same).is_empty());

        // Dropping one entry returns only the evicted image.
        let mut next = prev.clone();
        Arc::make_mut(&mut next.thumbnails).remove("https://example.org/evicted.jpg");
        let removed = prev.removed_thumbnails(&next);
        assert_eq!(removed.len(), 1);
        assert!(Arc::ptr_eq(&removed[0], &evicted));
    }
}
