//! What makes the work of every mining thread its own. All threads of a miner work on one job, and two machines of one
//! owner on jobs that pay the same address, so without this they would hash the same headers.

/// A run of the program: eight bytes that no other run has, in this computer or another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Run([u8; 8]);

impl Run {
    /// From the operating system's randomness.
    pub(super) fn draw() -> Self {
        use std::hash::{BuildHasher, Hasher, RandomState};
        Self(RandomState::new().build_hasher().finish().to_le_bytes())
    }

    /// The extranonce of the mining thread `thread` for its `roll`th header.
    pub(super) fn extranonce(self, thread: usize, roll: u64) -> Vec<u8> {
        let thread = u16::try_from(thread).unwrap_or(u16::MAX);
        [&self.0[..], &thread.to_le_bytes(), &roll.to_le_bytes()].concat()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn no_two_runs_threads_or_rolls_have_the_same_extranonce() {
        let runs: Vec<Run> = (0..50).map(|_| Run::draw()).collect();
        let mut all = HashSet::new();
        for run in &runs {
            for thread in [0, 1, 2, 255, 256, 511] {
                for roll in [0, 1, 256, u64::MAX] {
                    let extranonce = run.extranonce(thread, roll);
                    assert_eq!(extranonce.len(), 18);
                    assert!(all.insert(extranonce), "{run:?} {thread} {roll}");
                }
            }
        }
    }
}
