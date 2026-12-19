//! Renderer callbacks, resource capture and draw filtering.
pub(crate) mod clip;
pub(crate) mod geometry;
mod worker;

pub(super) fn shutdown() {
    let surfaces = geometry::close();
    let shield = clip::close();
    if cfg!(feature = "fx-trace") {
        let state = |thread: &Option<std::thread::JoinHandle<()>>| match thread {
            None => "idle",
            Some(handle) if handle.is_finished() => "exited",
            Some(_) => "disconnected",
        };
        crate::log(format!(
            "CPU workers shutdown surfaces={} shield={}",
            state(&surfaces),
            state(&shield)
        ));
    }
}
