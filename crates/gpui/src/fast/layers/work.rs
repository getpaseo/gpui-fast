//! A bounded estimate of whether rebuilding a layer still saves work.
//!
//! Counting changed frames alone misses infrequent repaints of large
//! overscan regions. Count the rows and drawing operations actually rebuilt
//! in units of the visible content instead, including scroll extensions and
//! input rebuilds. This is a work estimate, not a CPU or GPU timing guarantee.

const WINDOW: usize = 32;
/// How many times what drawing content directly costs painting it into a
/// layer afresh costs: it is laid out, prepainted and painted as it is
/// without the layer, and besides, every tile it reaches is hashed and
/// rasterized again, and its records are built anew. Painting a list's
/// shown rows afresh every frame costs two to two and a half times drawing
/// them without the layer, and a scrolling `div`'s content 1.7 times per
/// viewport painted (gpui_perf's scroll and chat scenarios). Rows added to
/// a layer that keeps the rest cost about what drawing them directly does.
pub(crate) const REPAINT_COST: f32 = 2.;
// Leave room for hashing, carrying records and rasterizing/compositing tiles.
const FRAME_OVERHEAD: f32 = 0.25;
// A layer whose last this many drawn frames cost more than drawing directly would
// have, their upkeep included, half of them or more each costing more, is
// dropped without waiting for the whole window: a scroll too fast for its
// overscan, or content refreshed on every other frame, does not pay for it,
// and every frame it is kept costs more than drawing without it. One broad
// refresh among cheap frames does not trip it, nor do two: what is left to
// catch a refresh that recurs more sparsely is the average over the window.
const RECENT: usize = 6;

pub(crate) struct WorkBudget {
    samples: [f32; WINDOW],
    total: f32,
    next: usize,
    len: usize,
    frame: Option<u64>,
}

impl Default for WorkBudget {
    fn default() -> Self {
        Self {
            samples: [0.; WINDOW],
            total: 0.,
            next: 0,
            len: 0,
            frame: None,
        }
    }
}

impl WorkBudget {
    pub(crate) fn note(&mut self, frame: u64, work: f32) {
        let work = work.clamp(0., WINDOW as f32 * 2.);
        match self.frame {
            // Building the cache once is an investment, not recurring work.
            None => self.frame = Some(frame),
            Some(previous) if previous == frame => {
                if self.len > 0 {
                    let last = (self.next + WINDOW - 1) % WINDOW;
                    self.samples[last] += work;
                    self.total += work;
                }
            }
            Some(_) => {
                self.total -= self.samples[self.next];
                self.samples[self.next] = work + FRAME_OVERHEAD;
                self.total += self.samples[self.next];
                self.next = (self.next + 1) % WINDOW;
                self.len = (self.len + 1).min(WINDOW);
                self.frame = Some(frame);
            }
        }
    }

    pub(crate) fn over_budget(&self) -> bool {
        (self.len == WINDOW && self.total >= WINDOW as f32) || self.recent_over()
    }

    /// Whether the last [`RECENT`] frames cost more than drawing directly
    /// would have, half of them or more each costing more.
    fn recent_over(&self) -> bool {
        if self.len < RECENT {
            return false;
        }
        let direct = 1.;
        let recent = (1..=RECENT).map(|back| self.samples[(self.next + WINDOW - back) % WINDOW]);
        let over = recent.clone().filter(|sample| *sample > direct).count();
        over * 2 >= RECENT && recent.sum::<f32>() > direct * RECENT as f32
    }
}

#[cfg(test)]
mod tests {
    use super::WorkBudget;

    #[test]
    fn broad_repaints_below_the_changed_frame_threshold_exhaust_the_budget() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..=32 {
            budget.note(frame, if frame % 4 == 0 { 5. } else { 0.2 });
        }
        assert!(budget.over_budget());
    }

    #[test]
    fn sparse_but_large_repaints_exhaust_the_budget() {
        let mut budget = WorkBudget::default();
        budget.note(0, 25.);
        for frame in 1..=32 {
            budget.note(frame, if frame % 16 == 0 { 25. } else { 0. });
        }
        assert!(budget.over_budget());
    }

    #[test]
    fn sparse_repaints_and_small_scroll_extensions_keep_the_layer() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..=10_000 {
            budget.note(frame, if frame % 16 == 0 { 5. } else { 0.2 });
            assert!(!budget.over_budget());
        }
        assert_eq!(budget.len, 32);
    }

    #[test]
    fn two_broad_refreshes_among_composited_frames_keep_the_layer() {
        for gap in [1, 52] {
            let mut budget = WorkBudget::default();
            budget.note(0, 5.);
            for frame in 1..=100 {
                let refresh = frame == 3 || frame == 3 + gap;
                let work = if refresh { 10. } else { 0. };
                budget.note(frame, work);
                assert!(!budget.over_budget(), "gap {gap}, frame {frame}");
            }
        }
    }

    #[test]
    fn broad_refreshes_recurring_every_few_frames_exhaust_the_budget() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..=32 {
            budget.note(frame, if frame % 8 == 0 { 10. } else { 0. });
        }
        assert!(budget.over_budget());
    }

    #[test]
    fn a_small_refresh_can_still_be_amortized() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..=32 {
            let work = if frame % 8 == 0 { 1.5 } else { 0. };
            budget.note(frame, work);
        }
        assert!(!budget.over_budget());
    }

    #[test]
    fn input_rebuilds_in_the_same_frame_are_not_free() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..=32 {
            budget.note(frame, 0.);
            budget.note(frame, 1.);
        }
        assert!(budget.over_budget());
    }

    #[test]
    fn frames_each_rebuilding_a_viewport_fall_back_within_a_few_frames() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..super::RECENT as u64 {
            budget.note(frame, 1.);
            assert!(!budget.over_budget(), "frame {frame}");
        }
        budget.note(super::RECENT as u64, 1.);
        assert!(budget.over_budget());
    }

    #[test]
    fn content_refreshed_every_other_frame_falls_back_within_a_few_frames() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..super::RECENT as u64 {
            budget.note(frame, if frame % 2 == 0 { 2. } else { 1. });
            assert!(!budget.over_budget(), "frame {frame}");
        }
        budget.note(super::RECENT as u64, 2.);
        assert!(budget.over_budget());
    }

    #[test]
    fn one_broad_frame_among_cheap_ones_keeps_the_layer() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..=64 {
            budget.note(frame, if frame % 6 == 0 { 3. } else { 0.1 });
            assert!(!budget.over_budget(), "frame {frame}");
        }
    }

    #[test]
    fn old_work_does_not_accumulate_forever() {
        let mut budget = WorkBudget::default();
        budget.note(0, 5.);
        for frame in 1..=32 {
            budget.note(frame, 5.);
        }
        assert!(budget.over_budget());
        for frame in 33..=64 {
            budget.note(frame, 0.);
        }
        assert!(!budget.over_budget());
    }
}
