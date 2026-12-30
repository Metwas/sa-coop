//! What a traffic car makes of the road in front of it. The server decides with
//! this where traffic goes, and each player's game what its copies of the cars
//! really have in front of them there.

use crate::Vec3;

/// Common civilian cars from vehicles.ide.
pub const CAR_MODELS: &[u16] = &[
    400, 401, 404, 405, 410, 418, 419, 421, 422, 426, 436, 445, 466, 467, 474, 475, 479, 491, 492, 496,
    507, 516, 517, 526, 527, 529, 540, 542, 546, 547, 549, 550, 551, 554, 561, 566, 567, 585, 600,
];

/// The car for a parking place that takes any: model and colours. The same for
/// everyone, as each game would fill it with a random one of its own.
pub fn parked_car(place: [i16; 3]) -> (u16, [u8; 2]) {
    let mut h = 0x811C_9DC5u32; // FNV-1a
    for b in place.iter().flat_map(|c| c.to_le_bytes()) {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    h ^= h >> 15;
    (CAR_MODELS[h as usize % CAR_MODELS.len()], [(h >> 8) as u8 % 127, (h >> 16) as u8 % 127])
}

/// How hard a driver who sees it coming brakes, and how far from the middle of
/// what's in front they stop (cars are up to 6 m long).
pub const EASY_BRAKE: f32 = 5.0;
pub const GAP: f32 = 7.5;
/// Half the width of road a car needs, with a little to spare.
const ROOM: f32 = 1.3;

/// How far along `path` (a car's next stretch of road, from the car) something
/// at `other` is in the way, and which way the road goes there. `facing` is
/// which way it points if it's a car, or zero.
pub fn in_the_way(path: &[Vec3], other: Vec3, facing: Vec3) -> Option<(f32, Vec3)> {
    let mut before = 0.0;
    let mut best: Option<(f32, f32, Vec3)> = None; // (aside, along, direction)
    for w in path.windows(2) {
        let seg = w[1] - w[0];
        let len = seg.length_2d();
        if len < 0.01 {
            continue;
        }
        let dir = Vec3::new(seg.x / len, seg.y / len, 0.0);
        let d = other - w[0];
        let along = d.x * dir.x + d.y * dir.y;
        let t = along.clamp(0.0, len);
        let aside = (Vec3::new(d.x - dir.x * t, d.y - dir.y * t, 0.0)).length_2d();
        let up = d.z - seg.z * (t / len);
        // level with the car or behind it isn't in front of it
        let across = (facing.x * dir.y - facing.y * dir.x).abs();
        let half = if facing == Vec3::ZERO { 0.7 } else { 1.0 + 1.5 * across };
        if aside < ROOM + half && up.abs() < 4.0 && before + along > 0.5 && best.is_none_or(|b| aside < b.0) {
            best = Some((aside, before + t, dir));
        } else if best.is_some() {
            break; // past where the road goes by it
        }
        before += len;
    }
    best.map(|(_, along, dir)| (along, dir))
}

/// The most speed that still lets a car stop behind something `along` metres
/// on, which is itself going `speed` the same way.
pub fn speed_behind(along: f32, speed: f32) -> f32 {
    speed.max(0.0) + (2.0 * EASY_BRAKE * (along - GAP).max(0.0)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_round_a_bend_but_not_the_next_lane() {
        let v = |x: f32, y: f32| Vec3::new(x, y, 0.0);
        let (north, east) = (v(0.0, 1.0), v(1.0, 0.0));
        // north for 10 m, then east
        let bend = [v(0.0, 0.0), v(0.0, 10.0), v(20.0, 10.0)];
        let (along, dir) = in_the_way(&bend, v(8.0, 10.5), Vec3::ZERO).unwrap();
        assert!((along - 18.0).abs() < 0.01 && dir == east);
        // straight on from the bend, beside the road, behind the car
        assert!(in_the_way(&bend, v(0.0, 16.0), Vec3::ZERO).is_none());
        assert!(in_the_way(&bend, v(4.0, 4.0), Vec3::ZERO).is_none());
        assert!(in_the_way(&bend, v(0.0, -3.0), north).is_none());
        // a car in the next lane isn't in the way, unless it's across both
        assert!(in_the_way(&bend, v(3.2, 5.0), north).is_none());
        assert!(in_the_way(&bend, v(3.2, 5.0), east).is_some());
        // on a bridge overhead
        assert!(in_the_way(&bend, Vec3::new(0.0, 5.0, 8.0), north).is_none());
    }

    #[test]
    fn parked_cars_are_the_same_for_all_but_not_all_the_same() {
        assert_eq!(parked_car([15904, -10200, 180]), parked_car([15904, -10200, 180]));
        let models: std::collections::HashSet<u16> = (0..200).map(|i| parked_car([15904 + i * 24, -10200, 180]).0).collect();
        assert!(models.len() > 25);
    }

    #[test]
    fn stops_short_of_what_stands_there() {
        assert_eq!(speed_behind(GAP - 1.0, 0.0), 0.0);
        // braking the whole way from there gets it down to nothing at the gap
        let v = speed_behind(GAP + 10.0, 0.0);
        assert!((v * v / (2.0 * EASY_BRAKE) - 10.0).abs() < 0.01);
        assert!(speed_behind(GAP, 8.0) == 8.0);
    }
}
