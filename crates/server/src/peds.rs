//! Server-authoritative pedestrians: they walk the stock pedestrian path graph
//! (pavements, crossings, parks) so every client sees the same people.

use gamedata::RoadGraph;
use protocol::{heading_from_dir, Vec3};
use rand::seq::SliceRandom;
use rand::Rng;

/// Civilian models used when peds.ide isn't available.
pub const FALLBACK_MODELS: &[u16] = &[7, 9, 10, 11, 12, 13, 14, 15, 17, 18, 19, 20, 21, 22, 23, 24, 25, 31, 38, 39, 40, 41, 44, 46, 47, 48, 53, 54, 55, 56, 57, 58, 59, 60];

pub const WALK_SPEED: f32 = 1.4;

#[derive(Clone, Debug)]
pub struct PedAgent {
    pub from: u32,
    pub to: u32,
    /// 0..1 along from->to
    pub t: f32,
    pub speed: f32,
    pub model: u16,
    /// sideways offset from the path centre, metres (variety; stays constant)
    pub side: f32,
    /// seconds left standing still (people pause now and then)
    pub pause: f32,
}

fn node(g: &RoadGraph, i: u32) -> Vec3 {
    let n = g.nodes[i as usize];
    Vec3::new(n.x, n.y, n.z)
}

fn offset(g: &RoadGraph, a: u32, b: u32, side: f32) -> Vec3 {
    let d = node(g, b) - node(g, a);
    let len = d.length_2d().max(0.001);
    Vec3::new(d.y / len * side, -d.x / len * side, 0.0)
}

/// Current position, heading, and the point it's walking towards.
pub fn pose(g: &RoadGraph, a: &PedAgent) -> (Vec3, f32, Vec3) {
    let p0 = node(g, a.from);
    let p1 = node(g, a.to);
    let off = offset(g, a.from, a.to, a.side);
    let pos = p0.lerp(p1, a.t) + off;
    let d = p1 - p0;
    (pos, heading_from_dir(d.x, d.y), p1 + off)
}

pub fn spawn(g: &RoadGraph, rng: &mut impl Rng, center: Vec3, players: &[Vec3], min_d: f32, max_d: f32, models: &[u16]) -> Option<PedAgent> {
    let cands = g.nodes_near(center.x, center.y, max_d);
    for _ in 0..12 {
        let &from = cands.choose(rng)?;
        let p = node(g, from);
        if players.iter().any(|pl| pl.distance(p) < min_d) {
            continue;
        }
        let &to = g.links[from as usize].choose(rng)?;
        let seg = node(g, to) - p;
        if seg.length_2d() < 0.5 || seg.z.abs() > seg.length_2d() * 1.5 {
            continue;
        }
        return Some(PedAgent {
            from,
            to,
            t: rng.gen_range(0.0..1.0),
            speed: WALK_SPEED * rng.gen_range(0.8..1.2),
            model: *models.choose(rng)?,
            side: rng.gen_range(-0.8..0.8),
            pause: 0.0,
        });
    }
    None
}

pub fn step(g: &RoadGraph, a: &mut PedAgent, dt: f32, rng: &mut impl Rng) {
    if a.pause > 0.0 {
        a.pause -= dt;
        return;
    }
    let mut dist = a.speed * dt;
    for _ in 0..4 {
        let len = (node(g, a.to) - node(g, a.from)).length().max(0.3);
        let remaining = (1.0 - a.t) * len;
        if dist < remaining {
            a.t += dist / len;
            return;
        }
        dist -= remaining;
        let options: Vec<u32> = g.links[a.to as usize].iter().copied().filter(|&n| n != a.from).collect();
        let next = options.choose(rng).copied().unwrap_or(a.from); // dead end: turn back
        a.from = a.to;
        a.to = next;
        a.t = 0.0;
        if rng.gen_bool(0.04) {
            a.pause = rng.gen_range(2.0..6.0);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gamedata::GameInstall;
    use rand::SeedableRng;

    #[test]
    fn peds_walk_the_pavements() {
        let Some(root) = GameInstall::guess() else { return };
        let g = GameInstall::new(root).ped_graph().unwrap();
        let mut rng = rand::rngs::StdRng::seed_from_u64(3);
        let c = Vec3::new(2495.0, -1687.0, 13.5);
        let mut peds: Vec<PedAgent> = (0..50).filter_map(|_| spawn(&g, &mut rng, c, &[], 0.0, 150.0, &[7])).collect();
        assert!(peds.len() > 40);
        for _ in 0..600 {
            for p in peds.iter_mut() {
                let before = pose(&g, p).0;
                step(&g, p, 0.1, &mut rng);
                let after = pose(&g, p).0;
                // Walking pace: never a jump.
                assert!((after - before).length_2d() < 3.0, "ped jumped {}", (after - before).length_2d());
            }
        }
    }
}
