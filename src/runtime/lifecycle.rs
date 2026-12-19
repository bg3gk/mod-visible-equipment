//! A shutdown notification may be nested inside the current update.
//! Close admission immediately and retire after the update releases its lock.
use std::sync::{
    Mutex, TryLockError,
    atomic::{AtomicU8, Ordering::SeqCst},
};

const OPEN: u8 = 0;
const CLOSING: u8 = 1;
const CLOSED: u8 = 2;

pub(super) struct Slot<T> {
    client: Mutex<Option<T>>,
    state: AtomicU8,
    finish: fn(Option<T>),
}

impl<T> Slot<T> {
    pub const fn new(finish: fn(Option<T>)) -> Self {
        Self {
            client: Mutex::new(None),
            state: AtomicU8::new(OPEN),
            finish,
        }
    }

    pub fn update(&self, apply: impl FnOnce(&mut Option<T>)) {
        if self.state.load(SeqCst) != OPEN {
            return;
        }
        // Drop the mutex guard before Exit, including on an unwind.
        let _exit = Exit(self);
        if let Ok(mut client) = self.client.lock()
            && self.state.load(SeqCst) == OPEN
        {
            apply(&mut client);
        }
    }

    pub fn shutdown(&self) {
        if self
            .state
            .compare_exchange(OPEN, CLOSING, SeqCst, SeqCst)
            .is_ok()
        {
            self.complete();
        }
    }

    fn complete(&self) {
        if self.state.load(SeqCst) != CLOSING {
            return;
        }
        let mut guard = match self.client.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            // Every holder completes the same handoff after unlocking.
            Err(TryLockError::WouldBlock) => return,
        };
        if self.state.swap(CLOSED, SeqCst) == CLOSING {
            let client = guard.take();
            drop(guard);
            (self.finish)(client);
        }
    }
}

struct Exit<'a, T>(&'a Slot<T>);
impl<T> Drop for Exit<'_, T> {
    fn drop(&mut self) {
        self.0.complete()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn nested_shutdown_finishes_once_after_the_current_update() {
        let slot = Slot::new(|value: Option<Arc<()>>| {
            drop(value.expect("duplicate shutdown"));
        });
        let client = Arc::new(());
        slot.update(|current| {
            *current = Some(client.clone());
            slot.shutdown();
            slot.update(|_| panic!("admitted after shutdown"));
            assert_eq!(Arc::strong_count(&client), 2);
        });
        assert_eq!(Arc::strong_count(&client), 1);
        slot.shutdown();
        slot.update(|_| panic!("recreated client"));
    }

    #[test]
    fn a_worker_releases_the_last_publication_even_on_unwind() {
        let slot = Slot::new(drop);
        let client = Arc::new(());
        let panic = std::panic::catch_unwind(|| {
            slot.update(|current| {
                *current = Some(client.clone());
                std::thread::scope(|group| group.spawn(|| slot.shutdown()).join().unwrap());
                panic!("failed update");
            })
        });
        assert!(panic.is_err());
        assert_eq!(slot.state.load(SeqCst), CLOSED);
        assert_eq!(Arc::strong_count(&client), 1);
    }

    #[test]
    fn closing_an_idle_slot_needs_no_further_callback() {
        let slot = Slot::new(drop);
        let client = Arc::new(());
        slot.update(|current| *current = Some(client.clone()));
        slot.shutdown();
        assert_eq!(Arc::strong_count(&client), 1);
        slot.update(|_| panic!("admitted after shutdown"));
    }
}
