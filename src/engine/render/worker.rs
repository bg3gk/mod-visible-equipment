//! Bounded CPU work for one provider session. No engine reference, GPU object
//! or callback is required to finish a task or to discard an obsolete queue.
#![forbid(unsafe_code)]
use std::{
    sync::{
        Mutex, Once,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::{Builder, JoinHandle},
};

struct Running<T> {
    sender: SyncSender<T>,
    thread: JoinHandle<()>,
}

pub(super) struct Worker<T> {
    name: &'static str,
    capacity: usize,
    compute: fn(T),
    start: Once,
    closed: AtomicBool,
    queued: AtomicUsize,
    running: Mutex<Option<Running<T>>>,
}

impl<T: Send + 'static> Worker<T> {
    pub const fn new(name: &'static str, capacity: usize, compute: fn(T)) -> Self {
        Self {
            name,
            capacity,
            compute,
            start: Once::new(),
            closed: AtomicBool::new(false),
            queued: AtomicUsize::new(0),
            running: Mutex::new(None),
        }
    }

    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    /// The geometry provider serializes delivery on the active renderer.
    /// Other producers must still handle a competing enqueue.
    pub fn available(&self) -> usize {
        if self.closed() {
            0
        } else {
            self.capacity
                .saturating_sub(self.queued.load(Ordering::Acquire))
        }
    }

    // Only the requesting ECS phase can start a worker. Readback delivery
    // from a render hook must never wait for thread creation.
    pub fn prepare(&'static self) -> bool {
        self.start.call_once(|| {
            if self.closed() {
                return;
            }
            let (sender, receiver) = sync_channel(self.capacity);
            let thread = Builder::new().name(self.name.into()).spawn(move || {
                for job in receiver {
                    self.queued.fetch_sub(1, Ordering::Release);
                    if self.closed() {
                        break;
                    }
                    (self.compute)(job);
                }
            });
            let Ok(thread) = thread else {
                self.closed.store(true, Ordering::Release);
                crate::log(format!("Cannot start {} worker", self.name));
                return;
            };
            let mut slot = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if !self.closed() {
                *slot = Some(Running { sender, thread });
            }
        });
        !self.closed()
    }

    pub fn submit(&self, job: T) -> bool {
        let Ok(slot) = self.running.try_lock() else {
            return false;
        };
        let Some(worker) = slot.as_ref().filter(|_| !self.closed()) else {
            return false;
        };
        self.queued.fetch_add(1, Ordering::Relaxed);
        let result = worker.sender.try_send(job);
        if result.is_err() {
            self.queued.fetch_sub(1, Ordering::Release);
        }
        drop(slot);
        // A rejected task can own large buffers. Drop it outside the lock.
        result.is_ok()
    }

    /// Dropping the only sender wakes a blocked receiver. In-flight work
    /// owns its bytes and may return after shutdown. Never join it in BG3.
    pub fn close(&self) -> Option<JoinHandle<()>> {
        self.closed.store(true, Ordering::Release);
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .map(|worker| worker.thread)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc::channel};

    type Job = Box<dyn FnOnce() + Send>;
    fn run(job: Job) {
        job();
    }

    #[test]
    #[ignore = "release microbenchmark of bounded CPU queue admission"]
    fn queue_admission_timings() {
        use std::{hint::black_box, sync::Barrier, time::Instant};
        const WIDTH: usize = 16;
        const BATCHES: usize = 400;
        type Packet = [usize; 12];
        static RENDEZVOUS: std::sync::LazyLock<Barrier> =
            std::sync::LazyLock::new(|| Barrier::new(2));
        fn consume(packet: Packet) {
            if packet[0] == 0 {
                RENDEZVOUS.wait();
                RENDEZVOUS.wait();
            } else if packet[0] == WIDTH {
                RENDEZVOUS.wait();
            }
        }
        // Keep the receiver parked throughout the timed region. Both paths
        // admit the same packets without competing with the worker or a clock.
        fn sample(send: &dyn Fn(Packet) -> bool) -> f64 {
            let mut elapsed = std::time::Duration::ZERO;
            for _ in 0..BATCHES {
                assert!(send([0; 12]));
                RENDEZVOUS.wait();
                let start = Instant::now();
                for i in 1..=WIDTH {
                    assert!(send(black_box([i; 12])));
                }
                elapsed += start.elapsed();
                RENDEZVOUS.wait();
                RENDEZVOUS.wait();
            }
            elapsed.as_secs_f64() * 1e9 / (BATCHES * WIDTH) as f64
        }
        static WORKER: Worker<Packet> = Worker::new("test admission", WIDTH, consume);
        let (tx, rx) = sync_channel(WIDTH);
        let control = std::thread::spawn(move || rx.into_iter().for_each(consume));
        assert!(WORKER.prepare());
        let direct = |job| tx.try_send(job).is_ok();
        sample(&direct);
        sample(&|job| WORKER.submit(job));
        for i in 0..5 {
            let queue = |job| WORKER.submit(job);
            let (channel, delivery) = if i % 2 == 0 {
                (sample(&direct), sample(&queue))
            } else {
                let measured = sample(&queue);
                (sample(&direct), measured)
            };
            eprintln!(
                "admission pair={} batch={WIDTH} direct_ns={channel:.2} worker_ns={delivery:.2}",
                i + 1
            );
        }
        drop(tx);
        control.join().unwrap();
        WORKER.close().unwrap().join().unwrap();
    }

    #[test]
    fn no_implicit_start_or_resurrection_after_shutdown() {
        static WORKER: Worker<Job> = Worker::new("test cold", 1, run);
        assert!(!WORKER.submit(Box::new(|| panic!())));
        assert!(WORKER.close().is_none());
        assert!(!WORKER.prepare());
        assert!(!WORKER.submit(Box::new(|| panic!())));
    }

    #[test]
    fn the_same_thread_serves_successive_worlds_and_exits_when_idle() {
        static WORKER: Worker<Job> = Worker::new("test idle", 2, run);
        let (tx, rx) = channel();
        for _ in 0..2 {
            assert!(WORKER.prepare());
            let result = tx.clone();
            assert!(WORKER.submit(Box::new(move || {
                result.send(std::thread::current().id()).unwrap();
            })));
        }
        assert_eq!(rx.recv().unwrap(), rx.recv().unwrap());
        WORKER.close().unwrap().join().unwrap();
        assert!(WORKER.close().is_none());
        assert!(!WORKER.prepare());
    }

    #[test]
    fn admission_follows_dequeue_and_cannot_reopen_a_closed_worker() {
        static WORKER: Worker<Job> = Worker::new("test capacity", 1, run);
        let (tx, rx) = channel();
        let (resume, waiting) = channel();
        assert!(WORKER.prepare());
        let first = tx.clone();
        assert!(WORKER.submit(Box::new(move || {
            first.send(1).unwrap();
            waiting.recv().unwrap();
        })));
        assert_eq!(rx.recv().unwrap(), 1);
        assert_eq!(WORKER.available(), 1);
        assert!(WORKER.submit(Box::new(move || tx.send(2).unwrap())));
        assert_eq!(WORKER.available(), 0);
        assert!(!WORKER.submit(Box::new(|| panic!("duplicate admission"))));
        assert_eq!(WORKER.available(), 0);
        resume.send(()).unwrap();
        assert_eq!(rx.recv().unwrap(), 2);
        assert_eq!(WORKER.available(), 1);
        WORKER.close().unwrap().join().unwrap();
        assert_eq!(WORKER.available(), 0);
    }
    #[test]
    fn a_full_queue_closes_without_waiting_and_drops_pending_sources() {
        static WORKER: Worker<Job> = Worker::new("test pending", 1, run);
        let (start_tx, start_rx) = channel();
        let (resume_tx, resume_rx) = channel();
        assert!(WORKER.prepare());
        assert!(WORKER.submit(Box::new(move || {
            start_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            assert!(WORKER.closed());
        })));
        start_rx.recv().unwrap();
        let stream = Arc::new(vec![0u8; 64]);
        let retained = Arc::downgrade(&stream);
        assert!(WORKER.submit(Box::new(move || {
            drop(stream);
            panic!("stale work ran");
        })));
        assert!(!WORKER.submit(Box::new(|| panic!("over capacity"))));
        let handle = WORKER.close().unwrap();
        assert!(!handle.is_finished());
        assert!(!WORKER.submit(Box::new(|| panic!("after close"))));
        resume_tx.send(()).unwrap();
        handle.join().unwrap();
        assert!(retained.upgrade().is_none());
    }
}
