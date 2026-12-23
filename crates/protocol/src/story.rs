//! Linked story missions.
//!
//! `main.scm` missions run in one game only: the story host's. Everyone else's
//! game refuses its own mission triggers and shows what the host's mission
//! does. The host sends a [`StoryState`] (all of it, again and again: a lost
//! one doesn't matter) and [`StoryEvent`]s (once each, reliable, in order).

use crate::Vec3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A mission marker's rectangle. `z` below -50: any height.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct StoryArea {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub z: f32,
}

impl StoryArea {
    pub fn around(p: Vec3, r: f32) -> StoryArea {
        StoryArea { x1: p.x - r, y1: p.y - r, x2: p.x + r, y2: p.y + r, z: p.z }
    }
    pub fn holds(&self, p: Vec3, slack: f32) -> bool {
        p.x > self.x1.min(self.x2) - slack
            && p.x < self.x1.max(self.x2) + slack
            && p.y > self.y1.min(self.y2) - slack
            && p.y < self.y1.max(self.y2) + slack
            && (self.z < -50.0 || (p.z - self.z).abs() < 4.0)
    }
}

/// Room for several players around one small marker.
pub const MARKER_SLACK: f32 = 3.0;

/// Who isn't at the marker yet. A player whose place isn't known isn't there.
pub fn missing<'a>(area: &StoryArea, partners: &'a [(String, Option<Vec3>)]) -> Vec<&'a str> {
    partners.iter().filter(|(_, p)| !p.is_some_and(|p| area.holds(p, MARKER_SLACK))).map(|(n, _)| n.as_str()).collect()
}

/// One radar blip, as the game keeps it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct StoryBlip {
    /// the host's slot: the same blip keeps it
    pub slot: u8,
    pub pos: Vec3,
    pub colour: u32,
    pub size: u16,
    pub sprite: u8,
    pub flags: u8,
    pub display: u8,
    /// a mission's start point (Sweet's "S")
    pub contact: bool,
}

pub const MAX_STORY_BLIPS: usize = 48;
pub const MAX_STORY_AREAS: usize = 12;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct StoryState {
    /// goes up with every one sent
    pub rev: u32,
    /// which run of the host's game this is; a new one starts counting again
    pub run: u32,
    /// events sent so far, so someone who's just joined knows where to begin
    pub events: u32,
    /// script name of the mission that's running
    pub mission: Option<String>,
    /// the host stands in this marker until everyone's there
    pub waiting: Option<StoryArea>,
    pub blips: Vec<StoryBlip>,
    pub areas: Vec<StoryArea>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    /// queued subtitle
    Message,
    /// subtitle, now
    MessageNow,
    Big,
    BigQueued,
    Clear,
    ClearSmall,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum StoryEvent {
    MissionStarted { name: String },
    MissionEnded { name: String, passed: bool, reward: i32 },
    /// `text` in the game's own encoding; `flag` is a big message's style
    Text { kind: TextKind, text: Vec<u8>, time: u32, flag: u16, numbers: Option<[i32; 6]> },
    CutsceneLoad { name: String },
    CutsceneStart { area: u8 },
    CutsceneEnd,
    /// come to the host: its mission moved it, or it started without waiting
    Follow { pos: Vec3, heading: f32, area: u8 },
}

/// Longest text the game's message buffers take safely.
pub const MAX_STORY_TEXT: usize = 380;

/// Reliable messages arrive, but not always in the order they were sent.
#[derive(Debug, Default)]
pub struct InOrder {
    run: u32,
    /// the next one due; None until a state has said where to begin
    next: Option<u32>,
    held: BTreeMap<u32, StoryEvent>,
}

impl InOrder {
    /// A state came: `events` had been sent by then.
    pub fn begin(&mut self, run: u32, events: u32) {
        if self.next.is_none() || self.run != run {
            if self.run != run {
                self.held.clear();
            }
            self.run = run;
            self.next = Some(events + 1);
            self.held.retain(|n, _| *n > events);
        }
    }
    /// `n` counts from 1.
    pub fn push(&mut self, run: u32, n: u32, e: StoryEvent) {
        if self.next.is_none() {
            // nothing known yet: keep what belongs to the newest run
            if self.run != run {
                self.held.clear();
                self.run = run;
            }
        } else if self.run != run {
            // the first of a new run can beat its state here
            *self = InOrder { run, next: Some(1), held: BTreeMap::new() };
        }
        if self.next.is_none_or(|next| n >= next) && self.held.len() < 512 {
            self.held.insert(n, e);
        }
    }
    pub fn pop(&mut self) -> Option<StoryEvent> {
        let next = self.next?;
        let e = self.held.remove(&next)?;
        self.next = Some(next + 1);
        Some(e)
    }
    pub fn reset(&mut self) {
        *self = InOrder::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(n: i32) -> StoryEvent {
        StoryEvent::MissionEnded { name: String::new(), passed: false, reward: n }
    }
    fn drain(q: &mut InOrder) -> Vec<i32> {
        std::iter::from_fn(|| q.pop()).map(|e| if let StoryEvent::MissionEnded { reward, .. } = e { reward } else { -1 }).collect()
    }

    #[test]
    fn everyone_must_be_at_the_marker() {
        let a = StoryArea::around(Vec3::new(2495.0, -1687.0, 13.0), 1.5);
        let at = |x, y, z| Some(Vec3::new(x, y, z));
        let p = vec![("near".into(), at(2498.0, -1686.0, 13.5)), ("far".into(), at(2520.0, -1687.0, 13.0)), ("roof".into(), at(2495.0, -1687.0, 25.0)), ("unknown".into(), None)];
        assert_eq!(missing(&a, &p), vec!["far", "roof", "unknown"]);
        assert!(missing(&a, &p[..1]).is_empty());
        assert!(missing(&a, &[]).is_empty(), "alone: nobody to wait for");
        // corners the wrong way round, any height
        let b = StoryArea { x1: 5.0, y1: 5.0, x2: -5.0, y2: -5.0, z: -100.0 };
        assert!(b.holds(Vec3::new(0.0, 0.0, 900.0), 0.0));
    }

    #[test]
    fn events_come_out_in_order() {
        let mut q = InOrder::default();
        q.push(7, 2, ev(2));
        assert!(drain(&mut q).is_empty(), "where to begin isn't known");
        q.begin(7, 0);
        assert!(drain(&mut q).is_empty(), "1 is still on its way");
        q.push(7, 3, ev(3));
        q.push(7, 1, ev(1));
        assert_eq!(drain(&mut q), vec![1, 2, 3]);
        q.push(7, 2, ev(2));
        assert!(drain(&mut q).is_empty(), "an old one again");
        q.begin(7, 99);
        q.push(7, 4, ev(4));
        assert_eq!(drain(&mut q), vec![4], "later states don't skip events on their way");
    }

    #[test]
    fn joining_late_and_a_restarted_host() {
        let mut q = InOrder::default();
        q.push(1, 11, ev(11));
        q.begin(1, 10);
        assert_eq!(drain(&mut q), vec![11]);
        // the host's game started over: its events before or after its state
        q.push(2, 1, ev(100));
        q.begin(2, 1);
        q.push(2, 2, ev(200));
        assert_eq!(drain(&mut q), vec![100, 200]);
    }
}
