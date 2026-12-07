//! Server-authoritative traffic. Cars follow the stock vehicle path graph
//! (data/Paths/NODES*.DAT); every client renders the same cars.

use gamedata::RoadGraph;
use protocol::{heading_from_dir, Vec3};
use rand::seq::SliceRandom;
use rand::Rng;

/// Common civilian cars from vehicles.ide.
pub const CAR_MODELS: &[u16] = &[
    400, 401, 404, 405, 410, 418, 419, 421, 422, 426, 436, 445, 466, 467, 474, 475, 479, 491, 492, 496,
    507, 516, 517, 526, 527, 529, 540, 542, 546, 547, 549, 550, 551, 554, 561, 566, 567, 585, 600,
];

/// Civilian ped models used as traffic drivers (filtered against peds.ide when available).
pub const DRIVER_MODELS: &[u16] = &[
    7, 14, 15, 17, 18, 19, 20, 21, 22, 23, 24, 25, 28, 29, 30, 32, 33, 34, 35, 36, 37, 44, 46, 47, 48, 57, 58,
    59, 60, 72, 73, 78, 94, 95, 98, 100, 101,
];

pub const CRUISE_SPEED: f32 = 13.0; // m/s ≈ 47 km/h
const ACCEL: f32 = 3.0;
const BRAKE: f32 = 9.0;
const LANE_OFFSET: f32 = 2.6;

#[derive(Clone, Debug)]
pub struct Agent {
    pub from: u32,
    pub to: u32,
    /// 0..1 along the from->to segment
    pub t: f32,
    pub speed: f32,
    pub driver_model: u16,
    /// Pre-chosen nodes after `to`, so turns are known in advance.
    pub route: Vec<u32>,
    /// been in a crash: seconds until it moves again
    pub stunned: f32,
}

const ROUTE_AHEAD: usize = 4;

/// Lane-offset end point of segment a->b.
fn lane_point(g: &RoadGraph, a: u32, b: u32) -> Vec3 {
    let p0 = node_pos(g, a);
    let p1 = node_pos(g, b);
    let d = p1 - p0;
    let len = d.length_2d().max(0.001);
    let off = offset_of(g, a, b);
    Vec3::new(p1.x + d.y / len * off, p1.y - d.x / len * off, p1.z + 0.5)
}

/// Keep `ROUTE_AHEAD` upcoming nodes planned.
pub fn plan(g: &RoadGraph, a: &mut Agent, rng: &mut impl Rng) {
    while a.route.len() < ROUTE_AHEAD {
        let (prev, at) = match a.route.len() {
            0 => (a.from, a.to),
            1 => (a.to, a.route[0]),
            n => (a.route[n - 2], a.route[n - 1]),
        };
        a.route.push(pick_next(g, prev, at, rng));
    }
}

/// Upcoming lane points: end of the current segment, then each planned segment.
pub fn waypoints(g: &RoadGraph, a: &Agent) -> Vec<Vec3> {
    let mut out = vec![lane_point(g, a.from, a.to)];
    let mut prev = a.to;
    for &n in &a.route {
        out.push(lane_point(g, prev, n));
        prev = n;
    }
    out
}

/// Sideways lane offset for driving a -> b (from the game's lane data).
fn offset_of(g: &RoadGraph, a: u32, b: u32) -> f32 {
    g.lane_offset(a, b).unwrap_or(LANE_OFFSET + g.nodes[a as usize].width * 0.5)
}

fn node_pos(g: &RoadGraph, i: u32) -> Vec3 {
    let n = g.nodes[i as usize];
    Vec3::new(n.x, n.y, n.z)
}

/// Segment endpoints shifted onto the right-hand lane.
fn lane_segment(g: &RoadGraph, a: &Agent) -> (Vec3, Vec3) {
    let p0 = node_pos(g, a.from);
    let p1 = node_pos(g, a.to);
    let d = p1 - p0;
    let len = d.length_2d().max(0.001);
    let off = offset_of(g, a.from, a.to);
    // right-hand perpendicular of (dx, dy) is (dy, -dx)
    let r = Vec3::new(d.y / len, -d.x / len, 0.0) * off;
    (p0 + r, p1 + r)
}

/// Position (slightly above the road so the client's physics can settle it) and heading.
pub fn pose(g: &RoadGraph, a: &Agent) -> (Vec3, f32) {
    let (s, e) = lane_segment(g, a);
    let p = s.lerp(e, a.t);
    let d = e - s;
    (Vec3::new(p.x, p.y, p.z + 1.0), heading_from_dir(d.x, d.y))
}

pub fn direction(g: &RoadGraph, a: &Agent) -> Vec3 {
    let (s, e) = lane_segment(g, a);
    let d = e - s;
    let len = d.length().max(0.001);
    d * (1.0 / len)
}

/// Spawn on a random linked node between `min_d` and `max_d` from `center`,
/// but never closer than `min_d` to any player (no popping in front of people).
pub fn spawn(g: &RoadGraph, rng: &mut impl Rng, center: Vec3, players: &[Vec3], min_d: f32, max_d: f32, drivers: &[u16]) -> Option<Agent> {
    let cands = g.nodes_near(center.x, center.y, max_d);
    for _ in 0..12 {
        let &from = cands.choose(rng)?;
        let p = node_pos(g, from);
        if players.iter().any(|pl| pl.distance(p) < min_d) {
            continue;
        }
        let &to = g.links[from as usize].choose(rng)?;
        // Skip degenerate or very vertical segments (ramps/interiors).
        let seg = node_pos(g, to) - p;
        if seg.length_2d() < 1.0 || seg.z.abs() > seg.length_2d() {
            continue;
        }
        let mut a = Agent { from, to, t: rng.gen_range(0.0..1.0), speed: CRUISE_SPEED * 0.6, driver_model: *drivers.choose(rng)?, route: vec![], stunned: 0.0 };
        plan(g, &mut a, rng);
        return Some(a);
    }
    None
}

/// Advance one agent. `blocked` = something is right in front of it.
pub fn step(g: &RoadGraph, a: &mut Agent, dt: f32, blocked: bool, rng: &mut impl Rng) {
    a.stunned = (a.stunned - dt).max(0.0);
    if a.stunned > 0.0 {
        a.speed = 0.0;
        return;
    }
    let target = if blocked { 0.0 } else { CRUISE_SPEED * corner_factor(g, a) };
    if a.speed < target {
        a.speed = (a.speed + ACCEL * dt).min(target);
    } else {
        a.speed = (a.speed - BRAKE * dt).max(target);
    }
    let mut dist = a.speed * dt;
    // Walk across as many segments as the distance covers.
    for _ in 0..4 {
        let (s, e) = lane_segment(g, a);
        let len = (e - s).length().max(0.5);
        let remaining = (1.0 - a.t) * len;
        if dist < remaining {
            a.t += dist / len;
            return;
        }
        dist -= remaining;
        plan(g, a, rng);
        let next = a.route.remove(0);
        a.from = a.to;
        a.to = next;
        a.t = 0.0;
        plan(g, a, rng);
    }
}

/// Choose the next node like a driver would: mostly straight on, sometimes a
/// proper left/right turn, never a U-turn or a hairpin back across the junction.
fn pick_next(g: &RoadGraph, from: u32, at: u32, rng: &mut impl Rng) -> u32 {
    let p0 = node_pos(g, from);
    let p1 = node_pos(g, at);
    let din = (p1 - p0).normalized();
    let mut options: Vec<(u32, f32)> = Vec::new();
    for &n in &g.links[at as usize] {
        if n == from {
            continue;
        }
        let dout = (node_pos(g, n) - p1).normalized();
        let cos = din.x * dout.x + din.y * dout.y;
        if cos < -0.2 {
            continue; // sharper than ~100 degrees: a hairpin / the other carriageway
        }
        // straight ahead strongly preferred, 90-degree turns still common
        let w = if cos > 0.85 { 6.0 } else { 1.0 + cos.max(0.0) * 2.0 };
        options.push((n, w));
    }
    if options.is_empty() {
        // only a hairpin or a dead end left: take the gentlest way out
        return g.links[at as usize]
            .iter()
            .copied()
            .filter(|&n| n != from)
            .max_by(|&a, &b| {
                let ca = (node_pos(g, a) - p1).normalized();
                let cb = (node_pos(g, b) - p1).normalized();
                (din.x * ca.x + din.y * ca.y).total_cmp(&(din.x * cb.x + din.y * cb.y))
            })
            .unwrap_or(from);
    }
    let total: f32 = options.iter().map(|o| o.1).sum();
    let mut r = rng.gen_range(0.0..total);
    for (n, w) in &options {
        if r < *w {
            return *n;
        }
        r -= w;
    }
    options[0].0
}

/// Slow down when the upcoming turn is sharp and we're near the end of the segment.
fn corner_factor(g: &RoadGraph, a: &Agent) -> f32 {
    if a.t < 0.6 {
        return 1.0;
    }
    let d0 = node_pos(g, a.to) - node_pos(g, a.from);
    let Some(&n) = a.route.first() else { return 1.0 };
    let d1 = node_pos(g, n) - node_pos(g, a.to);
    let l = (d0.length_2d() * d1.length_2d()).max(0.001);
    let worst = (d0.x * d1.x + d0.y * d1.y) / l;
    // straight: 1.0, right angle: ~0.45
    (0.45 + 0.55 * worst.max(0.0)).clamp(0.35, 1.0)
}

/// The next `len` metres of this car's route (its lane), starting where it is.
pub fn lookahead(g: &RoadGraph, a: &Agent, len: f32) -> Vec<Vec3> {
    let mut out = vec![pose(g, a).0];
    let mut left = len;
    for p in waypoints(g, a) {
        let last = *out.last().unwrap();
        let d = (p - last).length_2d();
        if d >= left {
            out.push(last + (p - last) * (left / d.max(0.001)));
            break;
        }
        left -= d;
        out.push(p);
    }
    out
}

/// Where two routes cross (2D): distance along each to the crossing point, and
/// the cosine between their directions there. Same-lane following is left to
/// `is_ahead`, so nearly parallel routes don't count.
pub fn crossing(p1: &[Vec3], p2: &[Vec3]) -> Option<(f32, f32)> {
    let mut d1 = 0.0;
    for a in p1.windows(2) {
        let (a0, a1) = (a[0], a[1]);
        let la = (a1 - a0).length_2d();
        let mut d2 = 0.0;
        for b in p2.windows(2) {
            let (b0, b1) = (b[0], b[1]);
            let lb = (b1 - b0).length_2d();
            if (a0.z - b0.z).abs() < 5.0 && la > 0.01 && lb > 0.01 {
                let r = Vec3::new(a1.x - a0.x, a1.y - a0.y, 0.0);
                let s = Vec3::new(b1.x - b0.x, b1.y - b0.y, 0.0);
                let den = r.x * s.y - r.y * s.x;
                let cos = (r.x * s.x + r.y * s.y) / (la * lb);
                if den.abs() > 1e-4 && cos.abs() < 0.8 {
                    let q = Vec3::new(b0.x - a0.x, b0.y - a0.y, 0.0);
                    let t = (q.x * s.y - q.y * s.x) / den;
                    let u = (q.x * r.y - q.y * r.x) / den;
                    if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
                        return Some((d1 + t * la, d2 + u * lb));
                    }
                }
            }
            d2 += lb;
        }
        d1 += la;
    }
    None
}

/// Where two routes conflict: they cross, or they come within 2.8 m of each
/// other at a shallow angle (a merge into the same lane). Following a car in
/// the same lane isn't a conflict (that's `is_ahead`'s job), nor is passing
/// in the opposite lane. Returns the distance along each route to that point.
pub fn conflict(p1: &[Vec3], p2: &[Vec3]) -> Option<(f32, f32)> {
    let cross = crossing(p1, p2);
    let s1 = sample(p1, 1.0);
    let s2 = sample(p2, 1.0);
    // One car already sits on the other's route ahead (same lane): following.
    let on_route = |pt: Vec3, s: &[(Vec3, f32, Vec3)]| s.iter().any(|&(q, d, _)| d > 0.5 && (q - pt).length_2d() < 2.8 && (q.z - pt.z).abs() < 4.0);
    if let (Some(&a0), Some(&b0)) = (p1.first(), p2.first()) {
        if on_route(b0, &s1) || on_route(a0, &s2) {
            return cross;
        }
    }
    let mut merge = None;
    'outer: for &(a, da, dir_a) in &s1 {
        for &(b, db, dir_b) in &s2 {
            if (a - b).length_2d() < 2.8 && (a.z - b.z).abs() < 4.0 {
                let cos = dir_a.x * dir_b.x + dir_a.y * dir_b.y;
                if cos < -0.3 {
                    continue; // oncoming
                }
                merge = Some((da, db));
                break 'outer;
            }
        }
    }
    match (cross, merge) {
        (Some(c), Some(m)) => Some(if c.0 <= m.0 { c } else { m }),
        (c, m) => c.or(m),
    }
}

/// Points every `step` metres along a polyline: (point, distance, direction).
fn sample(p: &[Vec3], step: f32) -> Vec<(Vec3, f32, Vec3)> {
    let mut out = vec![];
    let mut d = 0.0;
    for w in p.windows(2) {
        let seg = w[1] - w[0];
        let len = seg.length_2d();
        if len < 1e-3 {
            continue;
        }
        let dir = Vec3::new(seg.x / len, seg.y / len, 0.0);
        let mut t = 0.0;
        while t < len {
            out.push((w[0] + seg * (t / len), d + t, dir));
            t += step;
        }
        d += len;
    }
    out
}

/// True if `other` is within `range` metres ahead of a car at `pos` facing `dir`.
pub fn is_ahead(pos: Vec3, dir: Vec3, other: Vec3, range: f32) -> bool {
    let d = other - pos;
    let dist = d.length();
    if dist > range || dist < 0.1 || d.z.abs() > 4.0 {
        return false;
    }
    let along = d.x * dir.x + d.y * dir.y;
    let lateral = (d.x * dir.y - d.y * dir.x).abs();
    along > 0.0 && lateral < 2.2
}

#[cfg(test)]
mod tests {
    use super::*;
    use gamedata::GameInstall;
    use rand::SeedableRng;

    /// Drive many agents over the real road graph: routes must stay connected
    /// and waypoints must start right ahead of the car.
    #[test]
    fn merges_conflict_but_following_and_oncoming_do_not() {
        let v = |x: f32, y: f32| Vec3::new(x, y, 0.0);
        let main = [v(0.0, 0.0), v(30.0, 0.0)];
        // slip road joining the main lane at a shallow angle around x = 20
        let slip = [v(5.0, -6.0), v(20.0, -0.5), v(30.0, 0.0)];
        assert!(conflict(&main, &slip).is_some());
        // a car 10 m ahead in the same lane: following, not a conflict
        let ahead = [v(10.0, 0.0), v(40.0, 0.0)];
        assert!(conflict(&main, &ahead).is_none());
        // oncoming lane 5 m to the left
        let oncoming = [v(30.0, 5.0), v(0.0, 5.0)];
        assert!(conflict(&main, &oncoming).is_none());
    }

    #[test]
    fn crossing_routes_are_found_and_parallel_ones_ignored() {
        let v = |x: f32, y: f32| Vec3::new(x, y, 0.0);
        // east-bound and north-bound through (10, 0)
        let east = [v(0.0, 0.0), v(20.0, 0.0)];
        let north = [v(10.0, -6.0), v(10.0, 6.0)];
        let (d1, d2) = crossing(&east, &north).unwrap();
        assert!((d1 - 10.0).abs() < 1e-3 && (d2 - 6.0).abs() < 1e-3);
        // same direction, next lane: not a crossing
        let lane = [v(0.0, 3.0), v(20.0, 3.0)];
        assert!(crossing(&east, &lane).is_none());
        // routes that would cross only beyond their look-ahead: none
        let short = [v(10.0, -9.0), v(10.0, -4.0)];
        assert!(crossing(&east, &short).is_none());
    }

    #[test]
    fn routes_follow_real_links() {
        let Some(root) = GameInstall::guess() else { return };
        let g = GameInstall::new(root).road_graph().unwrap();
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        let center = Vec3::new(2495.0, -1687.0, 13.5);
        let mut agents: Vec<Agent> = (0..200).filter_map(|_| spawn(&g, &mut rng, center, &[], 0.0, 600.0, &[7])).collect();
        assert!(agents.len() > 150);
        for _ in 0..2400 {
            for a in agents.iter_mut() {
                step(&g, a, 0.05, false, &mut rng);
                assert_eq!(a.route.len(), ROUTE_AHEAD);
                let mut prev = a.to;
                for &n in &a.route {
                    assert!(g.links[prev as usize].contains(&n) || g.links[prev as usize].is_empty() || n == prev, "route jumps {prev}->{n}");
                    prev = n;
                }
                let (pos, _) = pose(&g, a);
                let wps = waypoints(&g, a);
                assert_eq!(wps.len(), ROUTE_AHEAD + 1);
                assert!((wps[0] - pos).length_2d() < 200.0, "first waypoint far away");
            }
        }
    }
}
