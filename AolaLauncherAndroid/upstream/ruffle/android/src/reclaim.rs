//! One pending cache trim per render thread. A full command queue is already a wakeup.
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy)]
pub enum TrimSource {
    Manual = 1,
    Governor = 2,
    System = 4,
}

const AGGRESSIVE: u8 = 8;

#[derive(Debug)]
pub struct TrimRequest {
    pub manual: bool,
    pub governor: bool,
    pub aggressive: bool,
}

#[derive(Default)]
pub struct PendingTrim(AtomicU8);

impl PendingTrim {
    /// Returns true when the caller must wake the engine.
    pub fn request(&self, source: TrimSource, aggressive: bool) -> bool {
        let bits = source as u8 | if aggressive { AGGRESSIVE } else { 0 };
        self.0.fetch_or(bits, Ordering::Release) == 0
    }

    /// Only the engine consumes requests, before processing each command.
    pub fn take(&self) -> Option<TrimRequest> {
        if self.0.load(Ordering::Acquire) == 0 {
            return None;
        }
        let bits = self.0.swap(0, Ordering::AcqRel);
        Some(TrimRequest {
            manual: bits & TrimSource::Manual as u8 != 0,
            governor: bits & TrimSource::Governor as u8 != 0,
            aggressive: bits & AGGRESSIVE != 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_requests_merge_without_losing_feedback_or_urgency() {
        let pending = PendingTrim::default();
        assert!(pending.request(TrimSource::Governor, false));
        assert!(!pending.request(TrimSource::System, true));
        assert!(!pending.request(TrimSource::Manual, false));
        let request = pending.take().unwrap();
        assert!(request.manual && request.governor && request.aggressive);
        assert!(pending.take().is_none());
        assert!(pending.request(TrimSource::System, false));
        let next = pending.take().unwrap();
        assert!(!next.manual && !next.governor && !next.aggressive);
    }

    #[test]
    fn a_full_queue_already_wakes_the_consumer() {
        let pending = PendingTrim::default();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        tx.send(()).unwrap();
        assert!(pending.request(TrimSource::Manual, false));
        assert!(tx.try_send(()).is_err());
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                rx.recv().unwrap();
                pending.take().unwrap()
            });
            assert!(worker.join().unwrap().manual);
        });
    }
}
