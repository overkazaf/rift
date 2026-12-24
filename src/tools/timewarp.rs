use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::terminal::grid::{Cell, Color};

/// Hard memory budget for stored TimeWarp snapshots (16 MiB).
pub const DEFAULT_MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;

pub struct TimeWarp {
    snapshots: VecDeque<Snapshot>,
    max_snapshots: usize,
    max_memory_bytes: usize,
    /// Approximate memory held by unique deduplicated `Arc<[Cell]>` rows
    /// currently referenced by live snapshots.
    row_pool: HashMap<u64, Vec<Weak<[Cell]>>>,
    /// Incrementally maintained byte count of unique live `Arc<[Cell]>` rows.
    unique_row_bytes: usize,
    /// Incrementally maintained byte count of snapshot vector/header metadata.
    meta_bytes: usize,
    /// Incrementally maintained byte count of lazily materialized snapshot grids.
    materialized_bytes: AtomicUsize,
    /// Number of snapshot evictions since the last dead-`Weak` pool prune.
    evictions_since_prune: usize,
    last_capture: Option<Instant>,
    min_interval: Duration,
}

struct Snapshot {
    rows: Vec<Arc<[Cell]>>,
    row_hashes: Vec<u64>,
    cursor_row: usize,
    cursor_col: usize,
    timestamp: Instant,
    /// Lazily materialized `Vec<Vec<Cell>>` ONLY when a frame is actually
    /// viewed via [`TimeWarp::get`] (zero allocation during capture).
    materialized: OnceLock<Vec<Vec<Cell>>>,
}

#[inline]
fn color_bits(c: Color) -> u64 {
    match c {
        Color::Default => 0,
        Color::Indexed(i) => (1u64 << 32) | i as u64,
        Color::Rgb(r, g, b) => (2u64 << 32) | ((r as u64) << 16) | ((g as u64) << 8) | b as u64,
    }
}

#[inline]
fn cell_eq(a: &Cell, b: &Cell) -> bool {
    a.c == b.c
        && a.fg == b.fg
        && a.bg == b.bg
        && a.attr_bits() == b.attr_bits()
        && a.wrap() == b.wrap()
        && a.is_spacer() == b.is_spacer()
        && a.extra_id() == b.extra_id()
}

fn row_eq(a: &[Cell], b: &[Cell]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| cell_eq(x, y))
}

/// Fast FNV-1a 64-bit hash over every visual field of a terminal row.
fn hash_row(row: &[Cell]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x100000001b3);
    };
    mix(&mut h, row.len() as u64);
    for cell in row {
        let meta = (cell.c as u64)
            | ((cell.attr_bits() as u64) << 32)
            | ((cell.wrap() as u64) << 46)
            | ((cell.is_spacer() as u64) << 47)
            | ((cell.extra_id() as u64) << 48);
        mix(&mut h, meta);
        mix(&mut h, color_bits(cell.fg));
        mix(&mut h, color_bits(cell.bg));
    }
    h
}

impl TimeWarp {
    pub fn new(max_snapshots: usize) -> Self {
        Self::with_memory_budget(max_snapshots, DEFAULT_MAX_MEMORY_BYTES)
    }

    pub fn with_memory_budget(max_snapshots: usize, max_memory_bytes: usize) -> Self {
        Self {
            snapshots: VecDeque::with_capacity(max_snapshots.min(1024)),
            max_snapshots,
            max_memory_bytes: max_memory_bytes.max(64 * 1024),
            row_pool: HashMap::new(),
            unique_row_bytes: 0,
            meta_bytes: 0,
            materialized_bytes: AtomicUsize::new(0),
            evictions_since_prune: 0,
            last_capture: None,
            min_interval: Duration::from_millis(100),
        }
    }

    #[inline]
    fn row_alloc_bytes(cols: usize) -> usize {
        cols.saturating_mul(std::mem::size_of::<Cell>()).saturating_add(32)
    }

    #[inline]
    fn snapshot_meta_bytes(num_rows: usize) -> usize {
        std::mem::size_of::<Snapshot>()
            .saturating_add(num_rows.saturating_mul(std::mem::size_of::<Arc<[Cell]>>() + 8))
    }

    fn intern_row(&mut self, row: &[Cell], hash: u64) -> Arc<[Cell]> {
        let bucket = self.row_pool.entry(hash).or_default();
        let mut found = None;
        bucket.retain(|w| match w.upgrade() {
            Some(arc) => {
                if found.is_none() && row_eq(&arc, row) {
                    found = Some(arc);
                }
                true
            }
            None => false,
        });
        if let Some(arc) = found {
            return arc;
        }
        let arc: Arc<[Cell]> = Arc::from(row);
        self.unique_row_bytes = self.unique_row_bytes.saturating_add(Self::row_alloc_bytes(row.len()));
        bucket.push(Arc::downgrade(&arc));
        arc
    }

    /// Pop the oldest snapshot and update incremental byte counters in O(rows).
    fn pop_front_snapshot(&mut self) -> bool {
        let Some(snap) = self.snapshots.pop_front() else {
            return false;
        };
        let meta = Self::snapshot_meta_bytes(snap.rows.len());
        self.meta_bytes = self.meta_bytes.saturating_sub(meta);
        if let Some(m) = snap.materialized.get() {
            let cell_sz = std::mem::size_of::<Cell>();
            let m_bytes: usize = m.iter().map(|r| r.len() * cell_sz + 24).sum();
            let mut cur = self.materialized_bytes.load(Ordering::Relaxed);
            while let Err(actual) = self.materialized_bytes.compare_exchange_weak(
                cur,
                cur.saturating_sub(m_bytes),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                cur = actual;
            }
        }
        // Drop each Arc one by one so that even rows repeated multiple times
        // within the same snapshot accurately trigger `strong_count == 1` on
        // the final reference.
        for arc in snap.rows {
            let sz = Self::row_alloc_bytes(arc.len());
            if Arc::strong_count(&arc) == 1 {
                self.unique_row_bytes = self.unique_row_bytes.saturating_sub(sz);
            }
            drop(arc);
        }
        self.evictions_since_prune = self.evictions_since_prune.saturating_add(1);
        true
    }

    /// Approximate bytes held by unique live rows + snapshot metadata (O(1)).
    pub fn memory_bytes(&self) -> usize {
        self.unique_row_bytes
            .saturating_add(self.meta_bytes)
            .saturating_add(self.materialized_bytes.load(Ordering::Relaxed))
    }

    fn prune_pool(&mut self) {
        self.row_pool.retain(|_, bucket| {
            bucket.retain(|w| w.strong_count() > 0);
            !bucket.is_empty()
        });
        self.evictions_since_prune = 0;
    }

    fn enforce_limits(&mut self) {
        let mut evicted = false;
        while self.snapshots.len() > self.max_snapshots {
            if !self.pop_front_snapshot() {
                break;
            }
            evicted = true;
        }
        if self.snapshots.len() > 1 && self.memory_bytes() > self.max_memory_bytes {
            while self.snapshots.len() > 1 && self.memory_bytes() > self.max_memory_bytes {
                if !self.pop_front_snapshot() {
                    break;
                }
                evicted = true;
            }
        }
        // Prune dead Weak pointers periodically rather than every capture tick.
        if (evicted && self.evictions_since_prune >= 32) || self.row_pool.len() > 4096 {
            self.prune_pool();
        }
    }

    pub fn capture(&mut self, grid: &[Vec<Cell>], cursor_row: usize, cursor_col: usize) {
        if self.max_snapshots == 0 {
            return;
        }
        let now = Instant::now();
        if !self.snapshots.is_empty() {
            if let Some(last) = self.last_capture {
                if now.duration_since(last) < self.min_interval {
                    return;
                }
            }
        }
        self.capture_inner(grid, cursor_row, cursor_col, now);
    }

    fn capture_inner(&mut self, grid: &[Vec<Cell>], cursor_row: usize, cursor_col: usize, now: Instant) {
        self.last_capture = Some(now);
        let row_hashes: Vec<u64> = grid.iter().map(|r| hash_row(r)).collect();

        // Skip capturing an identical frame (zero extra memory when screen is idle).
        if let Some(prev) = self.snapshots.back() {
            if prev.cursor_row == cursor_row
                && prev.cursor_col == cursor_col
                && prev.row_hashes == row_hashes
                && prev.rows.len() == grid.len()
                && prev.rows.iter().zip(grid.iter()).all(|(a, b)| row_eq(a, b))
            {
                return;
            }
        }

        let mut rows = Vec::with_capacity(grid.len());
        for (row, &h) in grid.iter().zip(row_hashes.iter()) {
            rows.push(self.intern_row(row, h));
        }

        let meta = Self::snapshot_meta_bytes(rows.len());
        self.meta_bytes = self.meta_bytes.saturating_add(meta);
        self.snapshots.push_back(Snapshot {
            rows,
            row_hashes,
            cursor_row,
            cursor_col,
            timestamp: now,
            materialized: OnceLock::new(),
        });
        self.enforce_limits();
    }

    pub fn get(&self, steps_back: usize) -> Option<(&[Vec<Cell>], usize, usize, Duration)> {
        if steps_back >= self.snapshots.len() {
            return None;
        }
        let idx = self.snapshots.len() - 1 - steps_back;
        let snap = &self.snapshots[idx];
        let grid = snap.materialized.get_or_init(|| {
            let cell_sz = std::mem::size_of::<Cell>();
            let m: Vec<Vec<Cell>> = snap.rows.iter().map(|r| r.to_vec()).collect();
            let m_bytes: usize = m.iter().map(|r| r.len() * cell_sz + 24).sum();
            self.materialized_bytes.fetch_add(m_bytes, Ordering::Relaxed);
            m
        });
        Some((grid.as_slice(), snap.cursor_row, snap.cursor_col, snap.timestamp.elapsed()))
    }

    /// Zero-copy view of the structurally shared rows for a snapshot.
    #[allow(dead_code, clippy::type_complexity)]
    pub fn get_rows(&self, steps_back: usize) -> Option<(&[Arc<[Cell]>], usize, usize, Duration)> {
        if steps_back >= self.snapshots.len() {
            return None;
        }
        let idx = self.snapshots.len() - 1 - steps_back;
        let snap = &self.snapshots[idx];
        Some((&snap.rows, snap.cursor_row, snap.cursor_col, snap.timestamp.elapsed()))
    }

    pub fn snapshot_count(&self) -> usize {
        self.snapshots.len()
    }
}

pub struct TimeWarpBrowser {
    pub active: bool,
    pub position: usize,
}

impl TimeWarpBrowser {
    pub fn new() -> Self {
        Self {
            active: false,
            position: 0,
        }
    }

    pub fn enter(&mut self) {
        self.active = true;
        self.position = 0;
    }

    pub fn exit(&mut self) {
        self.active = false;
        self.position = 0;
    }

    pub fn step_back(&mut self, max: usize) {
        if self.position < max.saturating_sub(1) {
            self.position += 1;
        }
    }

    pub fn step_forward(&mut self) {
        self.position = self.position.saturating_sub(1);
    }

    pub fn jump_back(&mut self, n: usize, max: usize) {
        self.position = (self.position + n).min(max.saturating_sub(1));
    }

    pub fn jump_forward(&mut self, n: usize) {
        self.position = self.position.saturating_sub(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_grid(rows: usize, cols: usize, tag: char) -> Vec<Vec<Cell>> {
        let mut g = vec![vec![Cell::default(); cols]; rows];
        if rows > 0 && cols > 0 {
            g[0][0] = Cell::plain(tag);
        }
        g
    }

    #[test]
    fn zero_capacity_never_panics() {
        let mut tw = TimeWarp::new(0);
        let g = make_grid(4, 10, 'a');
        tw.capture(&g, 0, 0);
        assert_eq!(tw.snapshot_count(), 0);
        assert!(tw.get(0).is_none());
    }

    #[test]
    fn shares_unchanged_rows_and_skips_identical_frames() {
        let mut tw = TimeWarp::new(100);
        tw.min_interval = Duration::ZERO;
        let g1 = make_grid(40, 100, 'a');
        tw.capture(&g1, 0, 0);
        tw.capture(&g1, 0, 0); // identical -> skipped
        assert_eq!(tw.snapshot_count(), 1);

        let mut g2 = g1.clone();
        g2[0][1] = Cell::plain('b'); // only row 0 changes; 39 rows shared!
        tw.capture(&g2, 0, 1);
        assert_eq!(tw.snapshot_count(), 2);

        let (rows0, _, _, _) = tw.get_rows(0).unwrap();
        let (rows1, _, _, _) = tw.get_rows(1).unwrap();
        assert!(!Arc::ptr_eq(&rows0[0], &rows1[0]));
        for r in 1..40 {
            assert!(Arc::ptr_eq(&rows0[r], &rows1[r]), "row {r} should be structurally shared");
        }
    }

    #[test]
    fn enforces_memory_budget_by_evicting_oldest() {
        let mut tw = TimeWarp::with_memory_budget(500, 64 * 1024);
        tw.min_interval = Duration::ZERO;
        for i in 0..80u32 {
            // Make every row distinct so no sharing masks budget enforcement.
            let mut g = vec![vec![Cell::default(); 80]; 24];
            for (r, row) in g.iter_mut().enumerate() {
                row[0] = Cell::plain(char::from_u32(('A' as u32) + ((i + r as u32) % 26)).unwrap());
                row[1] = Cell::plain(char::from_u32(('0' as u32) + (i % 10)).unwrap());
                row[2] = Cell::plain(char::from_u32(('a' as u32) + ((i / 10) % 26)).unwrap());
            }
            tw.capture(&g, 0, 0);
        }
        assert!(tw.snapshot_count() >= 1);
        assert!(tw.snapshot_count() < 80, "budget should evict old frames");
        assert!(tw.memory_bytes() <= 64 * 1024, "memory_bytes={} exceeded cap", tw.memory_bytes());
        // Most recent frame is still readable via legacy get().
        let (latest, _, _, _) = tw.get(0).unwrap();
        assert_eq!(latest.len(), 24);
    }

    #[test]
    fn new_initializes_last_capture_to_none_and_incremental_memory_matches_pool() {
        let mut tw = TimeWarp::new(3);
        assert!(tw.last_capture.is_none());
        tw.min_interval = Duration::ZERO;
        for c in ['a', 'b', 'c', 'd', 'e'] {
            let g = make_grid(4, 10, c);
            tw.capture(&g, 0, 0);
        }
        assert_eq!(tw.snapshot_count(), 3);
        // Recompute ground truth from pool + snapshots and compare.
        let cell_sz = std::mem::size_of::<Cell>();
        let mut expected_unique = 0usize;
        for bucket in tw.row_pool.values() {
            for w in bucket {
                if let Some(arc) = w.upgrade() {
                    expected_unique += arc.len() * cell_sz + 32;
                }
            }
        }
        assert_eq!(tw.unique_row_bytes, expected_unique);
    }

    #[test]
    fn materialized_bytes_decrement_cleanly_on_eviction() {
        let mut tw = TimeWarp::new(2);
        tw.min_interval = Duration::ZERO;
        tw.capture(&make_grid(4, 10, 'a'), 0, 0);
        tw.capture(&make_grid(4, 10, 'b'), 0, 0);

        let before = tw.memory_bytes();
        // Materialize the oldest snapshot (steps_back = 1).
        let _ = tw.get(1).unwrap();
        let after_materialize = tw.memory_bytes();
        assert!(after_materialize > before);
        assert!(tw.materialized_bytes.load(Ordering::Relaxed) > 0);

        // Capturing a third snapshot evicts the materialized oldest snapshot.
        tw.capture(&make_grid(4, 10, 'c'), 0, 0);
        assert_eq!(tw.materialized_bytes.load(Ordering::Relaxed), 0);
    }
}
