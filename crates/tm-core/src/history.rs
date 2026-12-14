//! Bounded history of system counters for charts.

use crate::model::SystemInfo;
use std::collections::VecDeque;

/// Fixed-capacity, oldest-first history of the system counters the charts draw.
///
/// Memory use is bounded by `capacity * (2 + core_count)` floats.
#[derive(Clone, Debug)]
pub struct History {
    capacity: usize,
    cpu: VecDeque<f32>,
    memory_percent: VecDeque<f32>,
    cores: Vec<VecDeque<f32>>,
}

impl History {
    /// Create a history keeping at most `capacity` samples (at least one).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            cpu: VecDeque::with_capacity(capacity),
            memory_percent: VecDeque::with_capacity(capacity),
            cores: Vec::new(),
        }
    }

    /// Maximum number of samples kept.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of samples currently stored.
    pub fn len(&self) -> usize {
        self.cpu.len()
    }

    /// True when nothing has been recorded yet.
    pub fn is_empty(&self) -> bool {
        self.cpu.is_empty()
    }

    /// Record one sample, evicting the oldest when full.
    pub fn push(&mut self, s: &SystemInfo) {
        push_bounded(&mut self.cpu, self.capacity, s.cpu_total_percent);
        push_bounded(&mut self.memory_percent, self.capacity, s.memory_percent());
        // Grow the per-core set if the OS reports more cores than before,
        // back-filling the new cores with zeros so all series stay aligned.
        while self.cores.len() < s.cpu_per_core.len() {
            let mut q = VecDeque::with_capacity(self.capacity);
            q.extend(std::iter::repeat_n(0.0, self.cpu.len() - 1));
            self.cores.push(q);
        }
        for (i, q) in self.cores.iter_mut().enumerate() {
            push_bounded(
                q,
                self.capacity,
                s.cpu_per_core.get(i).copied().unwrap_or(0.0),
            );
        }
    }

    /// Total CPU percent, oldest first.
    pub fn cpu(&self) -> impl Iterator<Item = f32> + '_ {
        self.cpu.iter().copied()
    }

    /// Memory usage percent, oldest first.
    pub fn memory_percent(&self) -> impl Iterator<Item = f32> + '_ {
        self.memory_percent.iter().copied()
    }

    /// Most recent total CPU percent.
    pub fn latest_cpu(&self) -> Option<f32> {
        self.cpu.back().copied()
    }

    /// Number of cores seen so far.
    pub fn core_count(&self) -> usize {
        self.cores.len()
    }

    /// CPU percent for one core, oldest first. Empty for an unknown core.
    pub fn core(&self, index: usize) -> impl Iterator<Item = f32> + '_ {
        self.cores
            .get(index)
            .into_iter()
            .flat_map(|q| q.iter().copied())
    }
}

fn push_bounded(q: &mut VecDeque<f32>, capacity: usize, value: f32) {
    if q.len() == capacity {
        q.pop_front();
    }
    q.push_back(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SystemInfo;

    fn sys(cpu: f32, mem_used: u64) -> SystemInfo {
        SystemInfo {
            cpu_total_percent: cpu,
            memory_total_bytes: 100,
            memory_used_bytes: mem_used,
            ..Default::default()
        }
    }

    #[test]
    fn empty_history_yields_nothing() {
        let h = History::new(4);
        assert_eq!(h.len(), 0);
        assert_eq!(h.capacity(), 4);
        assert!(h.cpu().next().is_none());
        assert!(h.memory_percent().next().is_none());
    }

    #[test]
    fn history_is_oldest_first_and_bounded() {
        let mut h = History::new(3);
        for i in 1..=5 {
            h.push(&sys(i as f32, i));
        }
        assert_eq!(h.len(), 3);
        assert_eq!(h.cpu().collect::<Vec<_>>(), vec![3.0, 4.0, 5.0]);
        assert_eq!(h.memory_percent().collect::<Vec<_>>(), vec![3.0, 4.0, 5.0]);
        assert_eq!(h.latest_cpu(), Some(5.0));
    }

    #[test]
    fn zero_capacity_is_clamped_to_one() {
        let mut h = History::new(0);
        h.push(&sys(1.0, 1));
        h.push(&sys(2.0, 2));
        assert_eq!(h.len(), 1);
        assert_eq!(h.latest_cpu(), Some(2.0));
    }

    #[test]
    fn per_core_history_tracks_core_count_changes() {
        let mut h = History::new(4);
        h.push(&SystemInfo {
            cpu_per_core: vec![1.0, 2.0],
            ..Default::default()
        });
        h.push(&SystemInfo {
            cpu_per_core: vec![3.0, 4.0, 5.0],
            ..Default::default()
        });
        assert_eq!(h.core_count(), 3);
        assert_eq!(h.core(0).collect::<Vec<_>>(), vec![1.0, 3.0]);
        assert_eq!(
            h.core(2).collect::<Vec<_>>(),
            vec![0.0, 5.0],
            "missing older samples read as zero"
        );
        assert!(h.core(9).next().is_none());
    }
}
