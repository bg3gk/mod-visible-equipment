//! The payload, Vulkan allocation and permission to release are distinct.
//! A timeout expires the consumer without signalling a GPU fence.
use super::super::{JOBS, STAGING};
use super::{LIMIT, vk};

pub(super) fn aligned(sizes: &[u64]) -> Option<u64> {
    let size = sizes.iter().try_fold(0u64, |total, n| {
        total.checked_add(n.checked_next_multiple_of(4)?)
    })?;
    (size != 0 && size <= LIMIT as u64).then_some(size)
}

pub(super) fn room(used: impl ExactSizeIterator<Item = u64>, requested: u64) -> Option<u64> {
    remaining(used, requested, JOBS, STAGING as u64)
}

pub(super) fn remaining(
    mut used: impl ExactSizeIterator<Item = u64>,
    requested: u64,
    count: usize,
    bytes: u64,
) -> Option<u64> {
    if requested == 0 || used.len() >= count {
        return None;
    }
    let free = used.try_fold(bytes, u64::checked_sub)?;
    (requested <= free).then_some(free)
}

pub(super) fn fits(payload: u64, required: u64, available: u64) -> bool {
    (payload..=available).contains(&required)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Submission {
    Ready,
    Pending,
    Complete,
    Rejected,
    Uncertain,
}

impl Submission {
    pub(super) fn queued(status: Result<(), vk::Result>) -> Self {
        match status {
            Ok(()) => Self::Pending,
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY | vk::Result::ERROR_OUT_OF_HOST_MEMORY) => {
                Self::Rejected
            }
            Err(_) => Self::Uncertain,
        }
    }

    pub(super) fn advance(
        self,
        lost: bool,
        active: bool,
        check: impl FnOnce() -> Result<bool, vk::Result>,
    ) -> Self {
        match self {
            Self::Ready if lost || !active => Self::Rejected,
            Self::Pending if lost => Self::Uncertain,
            Self::Pending => match check() {
                Ok(true) => Self::Complete,
                Err(vk::Result::ERROR_DEVICE_LOST) => Self::Uncertain,
                Ok(false) | Err(_) => Self::Pending,
            },
            other => other,
        }
    }

    pub(super) fn disposable(self) -> bool {
        matches!(self, Self::Ready | Self::Rejected | Self::Complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_capacity_uses_driver_bytes_at_both_admission_points() {
        let cap = STAGING as u64;
        let payload = aligned(&[9, 2, 1]).unwrap();
        assert_eq!(payload, 20);
        assert_eq!(room([cap - 24].into_iter(), payload), Some(24));
        assert_eq!(room([cap - 24].into_iter(), 32), None);
        assert_eq!(room([cap - 32].into_iter(), 32), Some(32));
        assert!(fits(payload, 32, 32));
        assert!(!fits(payload, 32, 24));
        assert!(!fits(payload, 19, 32));
        assert_eq!(room([cap - 32, 16].into_iter(), 32), None);
        assert_eq!(room([1; JOBS].into_iter(), 1), None);
        assert_eq!(room([u64::MAX].into_iter(), 1), None);
        assert_eq!(aligned(&[LIMIT as u64, 1]), None);
        assert_eq!(aligned(&[u64::MAX]), None);
        assert_eq!(aligned(&[u64::MAX - 3, 5]), None);
    }

    #[test]
    fn cancellation_and_loss_never_prove_completion() {
        use Submission::*;
        let submitted = Submission::queued(Ok(()));
        assert!(!submitted.disposable());
        assert_eq!(submitted.advance(false, false, || Ok(false)), Pending);
        assert_eq!(
            submitted.advance(false, false, || Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY)),
            Pending
        );
        let done = submitted.advance(false, false, || Ok(true));
        assert_eq!(done, Complete);
        assert!(done.disposable());
        let rejected = Submission::queued(Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY));
        assert_eq!(rejected, Rejected);
        assert!(rejected.disposable());
        assert_eq!(Ready.advance(true, false, || panic!()), Rejected);
        for state in [
            Submission::queued(Err(vk::Result::ERROR_DEVICE_LOST)),
            Submission::queued(Err(vk::Result::ERROR_UNKNOWN)),
            submitted.advance(false, false, || Err(vk::Result::ERROR_DEVICE_LOST)),
            submitted.advance(true, true, || panic!("queried a lost device")),
        ] {
            assert_eq!(state, Uncertain);
            assert!(!state.disposable());
            assert_eq!(
                state.advance(false, true, || panic!("resubmission")),
                Uncertain
            );
        }
    }
}
