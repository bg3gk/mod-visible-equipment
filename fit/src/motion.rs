//! Angular lag is integrated in world space. Only the final deflection is
//! written in the local socket frame, so changing a mount cannot drive itself.
use crate::Pose;
use glam::{Quat, Vec3};

#[derive(Default, Clone, Copy)]
pub struct Spring {
    current: Option<Pose>,
    linear: Vec3,
    angular: Vec3,
}
fn arc(mut q: Quat) -> Vec3 {
    if q.w < 0. {
        q = -q;
    }
    q.to_scaled_axis()
}
impl Spring {
    pub fn step(&mut self, goal: Pose, dt: f32, enabled: bool) -> Pose {
        let Some(p) = self
            .current
            .filter(|_| enabled && (0.0..=0.3).contains(&dt))
        else {
            *self = Self {
                current: Some(goal),
                ..Self::default()
            };
            return goal;
        };
        // Exact critically damped spring, rate in inverse seconds.
        let advance = |delta: Vec3, velocity: &mut Vec3| {
            let decay = (-21. * dt).exp();
            let impulse = *velocity + 21. * delta;
            *velocity = (*velocity - 21. * dt * impulse) * decay;
            (delta + impulse * dt) * decay
        };
        let dp = advance(p.position - goal.position, &mut self.linear);
        let da = advance(
            arc(p.rotation * goal.rotation.conjugate()),
            &mut self.angular,
        );
        let p = Pose {
            position: goal.position + dp,
            rotation: (Quat::from_scaled_axis(da) * goal.rotation).normalize(),
        };
        self.current = Some(p);
        p
    }
}

#[derive(Default, Clone, Copy)]
pub struct Swing {
    previous: Option<Pose>,
    velocity: Vec3,
    omega: Vec3,
    angle: Vec3,
    rate: Vec3,
    moving: bool,
}
#[derive(Default, Clone, Copy)]
pub struct Tuning {
    frequency: f32,
    damping: f32,
    linear: f32,
    angular: f32,
    drag: f32,
    limit: f32,
}
impl Tuning {
    pub fn new(id: &str, extent: Vec3, scale: f32, scroll: bool, grenade: bool) -> Self {
        let hash = id.bytes().fold(17u32, |h, c| (h * 31 + c as u32) % 65521);
        let jitter = (hash % 101) as f32 / 100. - 0.5;
        let size = (extent.max_element() * scale).clamp(0.08, 0.25);
        let girth = extent.min_element() / extent.max_element().max(0.0001);
        let f = 7.1 + 1.3 * girth - 5. * (size - 0.16)
            + 0.65 * jitter
            + if scroll {
                -0.95
            } else if grenade {
                0.35
            } else {
                0.
            };
        Self {
            frequency: f,
            damping: f * (0.45 + 0.12 * girth + 0.08 * jitter),
            linear: 12.5 * (1.08 - 0.20 * girth + 0.18 * jitter),
            angular: 0.28 * (1.1 - 0.14 * girth + 0.24 * jitter),
            drag: 3.1 * (1. + 0.2 * jitter),
            limit: 8.5f32
                .min(8.05 + 0.8 * jitter + 0.3 * (1. - girth))
                .to_radians(),
        }
    }
}
impl Swing {
    fn reset(&mut self, current: Pose) -> Quat {
        *self = Self {
            previous: Some(current),
            ..Self::default()
        };
        Quat::IDENTITY
    }
    pub fn weapon(
        &mut self,
        pose: Pose,
        lever: Vec3,
        out: Vec3,
        dt: f32,
        shield: bool,
        crowded: bool,
    ) -> Quat {
        let Some(old) = self.previous.replace(pose) else {
            return Quat::IDENTITY;
        };
        let delta = pose.position - old.position;
        let a = old.rotation;
        let b = pose.rotation;
        if !(1e-6..=0.30).contains(&dt)
            || delta.length() > 1.5
            || !delta.is_finite()
            || !lever.is_finite()
            || !out.is_finite()
            || !b.is_finite()
            || !a.is_finite()
            || [Vec3::X, Vec3::Y]
                .iter()
                .any(|&v| (a * v).dot(b * v) < 0.25)
        {
            return self.reset(pose);
        }
        let omega = Vec3::AXES
            .into_iter()
            .map(|v| (a * v).cross(b * v))
            .sum::<Vec3>()
            * (0.5 / dt);
        let dv = (delta / dt - self.velocity) * (1. - (-dt / 0.055).exp());
        self.velocity += dv;
        let lever = lever.normalize_or_zero();
        let mut force = lever.cross(dv / dt) * -0.024 - omega * 0.084;
        if shield {
            force *= 0.74;
        }
        let plane = out * force.dot(out);
        let other = force - plane;
        let max = if shield { 5.8f32 } else { 8.8 }.to_radians();
        let allowed = if other.cross(lever).dot(out) < 0. {
            if shield || crowded { 3.5f32 } else { 4.8 }.to_radians()
        } else {
            max
        };
        let target = (plane + other.clamp_length_max(allowed)).clamp_length_max(max * 1.35);
        let steps = (dt / 0.009).ceil() as usize;
        let h = dt / steps as f32;
        for _ in 0..steps {
            self.rate += ((target - self.angle) * 165. - self.rate * 17.) * h;
            self.angle = (self.angle + self.rate * h).clamp_length_max(max);
        }
        if self.angle.length() < 0.0009 && self.rate.length() < 0.005 {
            return Quat::IDENTITY;
        }
        Quat::from_scaled_axis(b.conjugate() * self.angle * -0.85)
    }
    pub fn belt(&mut self, pose: Pose, arm: Vec3, dt: f32, t: Tuning) -> Quat {
        let Some(old) = self.previous.replace(pose) else {
            return Quat::IDENTITY;
        };
        let delta = pose.position - old.position;
        let turn = arc(pose.rotation * old.rotation.conjugate());
        if !(1e-6..=1.).contains(&dt)
            || !turn.is_finite()
            || !delta.is_finite()
            || !arm.is_finite()
            || delta.length_squared() > 0.36f32.max(81. * dt * dt)
            || turn.length_squared() > 2.6
            || t.frequency <= t.damping
        {
            return self.reset(pose);
        }
        let velocity = delta / dt;
        let omega = turn / dt;
        if !self.moving {
            self.velocity = velocity;
            self.omega = omega;
            self.moving = true;
            return Quat::IDENTITY;
        }
        let blend = 1. - (-dt / 0.060).exp();
        let dv = (velocity - self.velocity) * blend;
        let dw = (omega - self.omega) * blend;
        self.velocity += dv;
        self.omega += dw;
        let drive = -arm.cross(dv / dt) * t.linear - dw / dt * t.angular - self.omega * t.drag;
        let f2 = t.frequency * t.frequency;
        let wd = (f2 - t.damping * t.damping).sqrt();
        let target = drive / (1. + drive.length_squared() / 441.).sqrt() / f2;
        let offset = self.angle - target;
        let decay = (-t.damping * dt).exp();
        let (b, a) = (wd * dt).sin_cos();
        let b = b / wd;
        self.angle = target + (offset * (a + t.damping * b) + self.rate * b) * decay;
        self.rate = (self.rate * (a - t.damping * b) - offset * (f2 * b)) * decay;
        if self.angle.length() > t.limit {
            let outward = self.angle.normalize();
            self.angle = outward * t.limit;
            self.rate -= outward * self.rate.dot(outward).max(0.);
        }
        Quat::from_scaled_axis(self.angle)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    // Sample the same motion at different rates. Comparing every 1/15 s
    // catches accidental frame-based integration or smoothing constants.
    fn trajectory(fps: usize) -> Vec<[f32; 2]> {
        let mut weapon = Swing::default();
        let mut belt = Swing::default();
        let tune = Tuning::new("potion", Vec3::splat(0.1), 1., false, false);
        let mut samples = Vec::new();
        for tick in 0..=fps * 6 {
            let t = (tick as f32 / fps as f32).min(4.);
            let phase = t * std::f32::consts::TAU;
            let pose = Pose {
                position: Vec3::X * (0.08 * phase.cos()),
                rotation: Quat::from_rotation_y(0.08 * phase.cos()),
            };
            let w = weapon.weapon(pose, Vec3::Y, Vec3::Z, 1. / fps as f32, false, false);
            let b = belt.belt(pose, -Vec3::Y, 1. / fps as f32, tune);
            if tick.is_multiple_of(fps / 15) {
                samples.push([
                    w.to_scaled_axis().z.to_degrees(),
                    b.to_scaled_axis().z.to_degrees(),
                ]);
            }
        }
        samples
    }
    #[test]
    fn same_trajectory_and_animation_pause() {
        let reference = trajectory(120);
        for fps in [15, 30, 60, 120] {
            let data = trajectory(fps);
            for i in 0..2 {
                let error = data
                    .iter()
                    .zip(&reference)
                    .map(|(p, q)| (p[i] - q[i]).powi(2))
                    .sum::<f32>();
                let rms = (error / data.len() as f32).sqrt();
                let peak = data.iter().map(|p| p[i].abs()).fold(0.0, f32::max);
                println!("fps={fps} item={i} peak={peak:.4} rms={rms:.4} deg");
                assert!(peak > 0.05 && rms < 1.);
                assert!(data.last().unwrap()[i].abs() < 0.01);
            }
        }
    }
    #[test]
    fn missing_outward_axis_does_not_poison_future_swing() {
        let mut motion = Swing::default();
        let mut sample = |x, out| {
            let pose = Pose {
                position: Vec3::X * x,
                rotation: Quat::IDENTITY,
            };
            motion.weapon(pose, Vec3::Y, out, 0.016, false, false)
        };
        sample(0., Vec3::Z);
        assert_ne!(sample(0.05, Vec3::Z), Quat::IDENTITY);
        assert_eq!(sample(0.06, Vec3::NAN), Quat::IDENTITY);
        assert_eq!(sample(0.06, Vec3::Z), Quat::IDENTITY);
    }
    #[test]
    fn dropped_samples_and_teleport_reset() {
        for fps in [15, 30, 60, 120] {
            let mut motion = Swing::default();
            let mut p = Pose {
                position: Vec3::ZERO,
                rotation: Quat::IDENTITY,
            };
            for i in 0..fps {
                p.position.x = (i as f32 * 0.7).sin() * 0.08;
                let q = motion.weapon(p, Vec3::Y, Vec3::Z, 1. / fps as f32, false, false);
                assert!(q.is_finite() && q.to_scaled_axis().length() <= 8.8f32.to_radians());
            }
            p.position.x += 10.;
            assert_eq!(
                motion.weapon(p, Vec3::Y, Vec3::Z, 0.016, false, false),
                Quat::IDENTITY
            );
        }
    }
}
