//! Fixed-size ring buffer of recent audio with absolute sample positions.

/// Keeps the last `capacity` samples. Positions count every sample ever pushed, so a
/// reader can ask for "everything since position N" and learn what it missed.
#[derive(Debug, Clone)]
pub struct RingBuffer {
    data: Vec<f32>,
    capacity: usize,
    /// Total samples pushed so far.
    written: u64,
}

impl RingBuffer {
    /// A buffer holding at most `capacity` samples (at least one).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            data: Vec::with_capacity(capacity),
            capacity,
            written: 0,
        }
    }

    /// Total samples pushed so far (the position after the newest sample).
    #[must_use]
    pub const fn position(&self) -> u64 {
        self.written
    }

    /// Position of the oldest sample still held.
    #[must_use]
    pub fn oldest(&self) -> u64 {
        self.written - self.data.len() as u64
    }

    /// Appends samples, overwriting the oldest when full.
    pub fn push(&mut self, samples: &[f32]) {
        for &sample in samples {
            #[allow(clippy::cast_possible_truncation)]
            let slot = (self.written % self.capacity as u64) as usize;
            if self.data.len() < self.capacity {
                self.data.push(sample);
            } else {
                self.data[slot] = sample;
            }
            self.written += 1;
        }
    }

    /// Samples from position `from` to the newest, and how many requested samples were
    /// already overwritten (dropped).
    #[must_use]
    pub fn read_since(&self, from: u64) -> (Vec<f32>, u64) {
        let start = from.max(self.oldest());
        let dropped = start - from.min(start);
        let mut out = Vec::with_capacity(
            usize::try_from(self.written - start.min(self.written)).unwrap_or(0),
        );
        for position in start..self.written {
            #[allow(clippy::cast_possible_truncation)]
            let slot = (position % self.capacity as u64) as usize;
            out.push(self.data[slot]);
        }
        (out, dropped)
    }

    /// Clears the samples (positions keep counting).
    pub fn clear(&mut self) {
        self.data.clear();
        // Keep slots aligned with positions after the clear.
        let used = self.written % self.capacity as u64;
        if used != 0 {
            self.written += self.capacity as u64 - used;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_everything_since_a_position() {
        let mut ring = RingBuffer::new(4);
        ring.push(&[1.0, 2.0, 3.0]);
        assert_eq!(ring.position(), 3);
        assert_eq!(ring.read_since(0), (vec![1.0, 2.0, 3.0], 0));
        assert_eq!(ring.read_since(2), (vec![3.0], 0));
        assert_eq!(ring.read_since(3), (vec![], 0));
    }

    #[test]
    fn overwrites_the_oldest_and_reports_drops() {
        let mut ring = RingBuffer::new(4);
        ring.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(ring.oldest(), 2);
        assert_eq!(ring.read_since(0), (vec![3.0, 4.0, 5.0, 6.0], 2));
        assert_eq!(ring.read_since(4), (vec![5.0, 6.0], 0));
    }

    #[test]
    fn clear_drops_samples_but_positions_keep_counting() {
        let mut ring = RingBuffer::new(4);
        ring.push(&[1.0, 2.0, 3.0]);
        ring.clear();
        let after = ring.position();
        assert!(after >= 3);
        ring.push(&[9.0]);
        assert_eq!(ring.read_since(after), (vec![9.0], 0));
        assert_eq!(ring.read_since(0).0, vec![9.0]);
    }
}
