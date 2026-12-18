use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
};

/// Shared state for a reactive source thread.
#[derive(Clone)]
pub(crate) struct SourceState {
    frames: Arc<AtomicU64>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl SourceState {
    pub(crate) fn new() -> Self {
        Self {
            frames: Arc::new(AtomicU64::new(0)),
            last_error: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn frame_sent(&self) {
        self.frames.fetch_add(
            1,
            Ordering::Relaxed,
        );
    }

    pub(crate) fn set_error(&self, message: impl Into<String>) {
        *self.last_error.lock().unwrap_or_else(|err| err.into_inner()) = Some(message.into());
    }

    pub(crate) fn clear_error(&self) {
        *self.last_error.lock().unwrap_or_else(|err| err.into_inner()) = None;
    }
}

/// Handle to a running reactive source. Dropping the handle stops the source.
pub struct SourceHandle {
    stop: Option<Box<dyn FnOnce() + Send>>,
    thread: Option<JoinHandle<()>>,
    state: SourceState,
}

impl SourceHandle {
    pub(crate) fn new(
        stop: impl FnOnce() + Send + 'static,
        thread: JoinHandle<()>,
        state: SourceState,
    ) -> Self {
        Self {
            stop: Some(Box::new(stop)),
            thread: Some(thread),
            state,
        }
    }

    /// Number of frames the source has submitted to the lighting stream.
    pub fn frames(&self) -> u64 {
        self.state.frames.load(Ordering::Relaxed)
    }

    /// Last runtime error reported by the source, if any.
    pub fn last_error(&self) -> Option<String> {
        self.state.last_error.lock().unwrap_or_else(|err| err.into_inner()).clone()
    }

    /// Whether the source thread has exited.
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn stop(&mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for SourceHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}
