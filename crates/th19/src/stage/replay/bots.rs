//! Record deterministic stress inputs from an on-time Human vs Human
//! round. Only the recorder can see these positions. Rollback peers get
//! the resulting button stream, never a controller fed by predictions.
use super::*;

struct Threat {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    radius: f32,
}

fn steer(x: f32, y: f32, target: f32, speeds: [f32; 4], danger: &[Threat]) -> u32 {
    let mut best = f32::INFINITY;
    let mut action = 0;
    for direction in [0, 64, 128, 16, 32, 80, 144, 96, 160] {
        for focus in [0, 8] {
            let diagonal = direction & 0x30 != 0 && direction & 0xc0 != 0;
            let speed = speeds[2 * usize::from(diagonal) + usize::from(focus != 0)];
            let axis = |mask| if direction & mask != 0 { speed } else { 0. };
            let vx = axis(128) - axis(64);
            let vy = axis(32) - axis(16);
            let mut cost = if focus != 0 { 0. } else { 1. };
            for t in [1., 3., 6., 9., 12.] {
                let a = (x + vx * t).clamp(-140., 140.);
                let b = (y + vy * t).clamp(32., 432.);
                cost += (target - a).abs() * 0.09
                    + (378. - b).abs() * 0.15
                    + (a.abs() - 119.).max(0.)
                    + (b - 406.).max(0.);
                for h in danger {
                    let dx = h.x + h.vx * t - a;
                    let dy = h.y + h.vy * t - b;
                    let d = dx * dx + dy * dy;
                    cost += 1700. / (1. + d)
                        + if d < h.radius * h.radius {
                            5000. / t
                        } else {
                            0.
                        };
                }
            }
            if cost < best {
                best = cost;
                action = direction | focus;
            }
        }
    }
    action
}

pub(super) fn input(stage: &Stage, base: usize, t: usize) -> Result<[u32; 2]> {
    let read = |a| word(stage, a).ok_or("missing test controller field");
    let float = |a| read(a).map(f32::from_bits);
    let fixed = |a| read(a).map(|v| v as i32 as f32 / 128.);
    let combat = Combat::read(stage, base)?;
    let mut words = [0; 2];
    for (side, out) in words.iter_mut().enumerate() {
        if combat.state[side] == 4 {
            *out = 4;
            continue;
        }
        let root = base + ROOT + side * STRIDE;
        let player = read(root + 4)? as usize;
        let x = fixed(player + 0x698)?;
        let y = fixed(player + 0x69c)?;
        let speeds = [
            fixed(player + 0x20e4)?,
            fixed(player + 0x20e8)?,
            fixed(player + 0x20ec)?,
            fixed(player + 0x20f0)?,
        ];
        let mut danger = Vec::new();
        let mut node = read(read(root)? as usize + 0x8156d8)? as usize;
        for _ in 0..stage.bullets[side] {
            let a = float(node + 0x650)?;
            let b = float(node + 0x654)?;
            if (a - x).abs() < 150. && (b - y).abs() < 150. {
                danger.push(Threat {
                    x: a,
                    y: b,
                    vx: float(node + 0x65c)?,
                    vy: float(node + 0x660)?,
                    radius: 11.,
                });
            }
            node = read(node + 4)? as usize;
        }
        let mut target = 0.;
        let mut best = f32::INFINITY;
        node = read(read(root + 8)? as usize + 0x4b50)? as usize;
        for _ in 0..stage.enemies[side] {
            let actor = node.checked_sub(ENEMY_NODE).ok_or("invalid test actor")?;
            let a = float(actor + 0x1278)?;
            let b = float(actor + 0x127c)?;
            if (a - x).abs() < 100. && (b - y).abs() < 100. {
                danger.push(Threat {
                    x: a,
                    y: b,
                    vx: 0.,
                    vy: 0.,
                    radius: 25.,
                });
            }
            let priority = (a - x).abs() + 0.35 * (y - b);
            if a.abs() < 145. && b > 0. && b < y - 45. && priority < best {
                best = priority;
                target = a;
            }
            node = read(node + 4)? as usize;
        }
        // Stagger charge/release cycles. Keep firing between charges.
        let phase = (t + side * 37) % (83 + side * 22);
        *out = steer(x, y, target, speeds, &danger) | u32::from(phase >= 3);
    }
    Ok(words)
}
