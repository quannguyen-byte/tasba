//! Muted, local Quick Look playback. The preview never owns Windows media keys.
use super::{Item, Queue, Worker};
use pilune_core::shelf::{Preview, ShelfUi};
use pilune_ui::Surface;
use std::sync::Arc;
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        Core::MediaSource,
        Playback::{MediaPlayer, MediaPlayerSurface},
    },
    Storage::StorageFile,
    UI::Composition::{CompositionStretch, Compositor},
    core::{HSTRING, Result},
};

fn source(path: &str) -> Result<MediaSource> {
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
    MediaSource::CreateFromStorageFile(&file)
}

struct Video {
    player: MediaPlayer,
    _output: MediaPlayerSurface,
    surface: Surface,
    ready: bool,
    paused: bool,
}

impl Drop for Video {
    fn drop(&mut self) {
        let _ = self.player.Close();
    }
}

#[derive(Default)]
pub(super) struct PreviewPlayer {
    id: Option<Arc<u64>>,
    video: Option<Video>,
}

impl PreviewPlayer {
    pub(super) fn sync(&mut self, ui: &ShelfUi, worker: &Worker, queue: &Arc<Queue>) {
        let Some((path, Preview::Video(_))) = &ui.preview else {
            *self = Self::default();
            return;
        };
        let id = ui.turn;
        if self.id.as_deref() != Some(&id) {
            self.video = None;
            let request = Arc::downgrade(self.id.insert(Arc::new(id)));
            let q = Arc::downgrade(queue);
            let path = path.clone();
            worker.slow(move || {
                if request.upgrade().is_none() {
                    return;
                }
                let src = source(&path).ok();
                if request.upgrade().is_none() {
                    return;
                }
                if let Some(q) = q.upgrade() {
                    q.push(Item::VideoSource(id, src));
                }
            });
        }
        if let Some(v) = &mut self.video
            && v.ready
            && v.paused != ui.paused
        {
            let result = if ui.paused {
                v.player.Pause()
            } else {
                v.player.Play()
            };
            if result.is_ok() {
                v.paused = ui.paused;
            }
        }
    }

    pub(super) fn open(
        &mut self,
        id: u64,
        src: Option<MediaSource>,
        comp: &Compositor,
        signal: impl Fn(bool) + Send + Sync + 'static,
    ) {
        if self.id.as_deref() != Some(&id) {
            return;
        }
        let Some(src) = src else { return };
        let create = || -> Result<Video> {
            let player = MediaPlayer::new()?;
            player.CommandManager()?.SetIsEnabled(false)?;
            player.SetIsMuted(true)?;
            player.SetIsLoopingEnabled(true)?;
            let output = player.GetSurface(comp)?;
            let brush = comp.CreateSurfaceBrushWithSurface(&output.CompositionSurface()?)?;
            brush.SetStretch(CompositionStretch::Uniform)?;
            let signal = Arc::new(signal);
            let opened = signal.clone();
            player.MediaOpened(&TypedEventHandler::new(move |_, _| {
                opened(true);
                Ok(())
            }))?;
            player.MediaFailed(&TypedEventHandler::new(move |_, _| {
                signal(false);
                Ok(())
            }))?;
            player.SetSource(&src)?;
            player.Play()?;
            Ok(Video {
                player,
                _output: output,
                surface: Surface::cover(id, Some(brush)),
                ready: false,
                paused: false,
            })
        };
        self.video = create().ok();
    }

    pub(super) fn ready(&mut self, id: u64, ok: bool) {
        if self.id.as_deref() != Some(&id) {
            return;
        }
        if !ok {
            self.video = None;
        } else if let Some(v) = &mut self.video {
            v.ready = true;
        }
    }

    pub(super) fn surface(&self) -> Option<&Surface> {
        self.video.as_ref().filter(|v| v.ready).map(|v| &v.surface)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    #[ignore = "Windows video decoder and repository MP4"]
    fn shelf_video_plays_pauses_and_releases() {
        let ui = pilune_ui::Ui::new().unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("docs")
            .join("media")
            .join("pilune.mp4");
        let mut player = PreviewPlayer::default();
        let worker = Worker::start();
        let queue = Arc::new(Queue::default());
        let mut state = ShelfUi::default();
        state.preview = Some((path.to_str().unwrap().to_string(), Preview::Video(None)));
        let (release, wait) = mpsc::channel();
        worker.slow(move || {
            let _ = wait.recv_timeout(Duration::from_secs(5));
        });
        for id in 1..=10 {
            state.turn = id;
            player.sync(&state, &worker, &queue);
        }
        release.send(()).unwrap();
        let (done, completed) = mpsc::channel();
        worker.slow(move || {
            let _ = done.send(());
        });
        completed.recv_timeout(Duration::from_secs(10)).unwrap();
        let mut items = queue.take();
        assert_eq!(items.len(), 1);
        let Item::VideoSource(10, Some(src)) = items.pop().unwrap() else {
            panic!("missing video")
        };
        let (tx, rx) = mpsc::channel();
        player.open(10, Some(src), ui.compositor(), move |ok| {
            let _ = tx.send(ok);
        });
        assert!(player.video.is_some());
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };
        let start_wait = std::time::Instant::now();
        loop {
            if let Ok(ok) = rx.try_recv() {
                assert!(ok);
                break;
            }
            assert!(
                start_wait.elapsed() < Duration::from_secs(10),
                "MediaOpened timeout"
            );
            let mut msg = MSG::default();
            // SAFETY: pump the test STA while Windows opens the media source.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        player.ready(10, true);
        player.ready(9, false);
        assert!(player.surface().unwrap().brush.is_some());
        let v = player.video.as_ref().unwrap();
        assert!(v.player.IsMuted().unwrap());
        assert!(!v.player.CommandManager().unwrap().IsEnabled().unwrap());
        let session = v.player.PlaybackSession().unwrap();
        let pos = || session.Position().unwrap().duration;
        let start = pos();
        std::thread::sleep(Duration::from_millis(750));
        assert!(pos() > start);
        state.paused = true;
        player.sync(&state, &worker, &queue);
        std::thread::sleep(Duration::from_millis(200));
        let paused = pos();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(pos(), paused);
        state.paused = false;
        player.sync(&state, &worker, &queue);
        std::thread::sleep(Duration::from_millis(450));
        assert!(pos() > paused);
        state.preview = None;
        player.sync(&state, &worker, &queue);
        assert!(player.video.is_none());
    }
}
