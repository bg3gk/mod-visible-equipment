//! Body-relative geometry and motion for Visible Equipment.
#![forbid(unsafe_code)]
pub mod belt;
pub mod motion;
pub mod profiles;
pub mod surface;
use glam::{Mat3, Quat, Vec3};

#[derive(Default, Copy, Clone, Debug, PartialEq)]
pub struct Pose {
    pub position: Vec3,
    pub rotation: Quat,
}
impl Pose {
    pub fn compose(self, other: Self) -> Self {
        Self {
            position: self.position + self.rotation * other.position,
            rotation: (self.rotation * other.rotation).normalize(),
        }
    }
    pub fn inverse(self) -> Self {
        let rotation = self.rotation.conjugate();
        Self {
            rotation,
            position: rotation * (-self.position),
        }
    }
}

pub const LANDMARKS: [&str; 4] = [
    "Dummy_Sheath_Upper_L",
    "Dummy_Sheath_Upper_R",
    "Dummy_Sheath_Lower_L",
    "Dummy_Sheath_Lower_R",
];

pub fn axes([l, r, lo, ro]: [Vec3; 4], scale: f32) -> Option<Pose> {
    let upper = (l + r) * 0.5;
    let lower = (lo + ro) * 0.5;
    let span = upper - lower;
    if !(0.12..=1.2).contains(&(span.length() / scale)) {
        return None;
    }
    let up = span.try_normalize()?;
    let normal = (l - r).cross(up).try_normalize()?;
    let left = up.cross(normal);
    Some(Pose {
        rotation: Quat::from_mat3(&Mat3::from_cols(left, up, normal)).normalize(),
        position: (upper + lower) * 0.5,
    })
}

/// In a deep crouch the spine bows past the chord connecting the upper
/// and lower sheath sockets. Keep the whole plane tangent to the chest.
/// The ranged socket sits beyond the clothes to allow for the weapon.
pub fn clear_spine(mut frame: Pose, spine: Vec3, ranged: Vec3, scale: f32) -> Pose {
    let normal = frame.rotation * Vec3::Z;
    let span = (ranged - spine).dot(normal) / scale;
    if (0.08..=0.40).contains(&span) {
        let thickness = span * 0.68;
        let depth = (frame.position - spine).dot(normal) / scale;
        frame.position += normal * ((thickness - depth).clamp(0., 0.085) * scale);
    }
    frame
}

/// Deflection about the plane normal is unrestricted here. Tilting away
/// from the torso is limited regardless of combined gear and frame rate.
pub fn constrain(lag: Quat, local_normal: Vec3) -> Quat {
    let angle = lag.to_scaled_axis();
    let twist = local_normal * angle.dot(local_normal);
    Quat::from_scaled_axis(twist + (angle - twist).clamp_length_max(0.7f32.to_radians()))
}
/// Choose actual points on the inward side of a model in a small grid
/// transverse to the push direction. This keeps empty regions of a bow,
/// books with a clasp and irregular custom props out of the contact test.
pub fn support_points(
    mesh: &[[Vec3; 3]],
    extent: Vec3,
    centre: Vec3,
    normal: Vec3,
    available: impl Fn() -> bool,
) -> Option<Vec<Vec3>> {
    if mesh.is_empty() || mesh.len() > 65536 || !normal.is_normalized() {
        return None;
    }
    const SIDE: usize = 5;
    let u = normal.any_orthonormal_vector();
    let v = normal.cross(u);
    let span = [extent.dot(u.abs()), extent.dot(v.abs())];
    if span.into_iter().any(|d| d <= 0.0001 || !d.is_finite()) {
        return None;
    }
    let mut cells = [None::<(f32, Vec3)>; SIDE * SIDE];
    for (index, triangle) in mesh.iter().enumerate() {
        if index % 512 == 0 && !available() {
            return None;
        }
        for &p in triangle {
            let d = p - centre;
            let grid = |axis: Vec3, span: f32| {
                ((d.dot(axis) / span + 0.5) * SIDE as f32).clamp(0., (SIDE - 1) as f32) as usize
            };
            let slot = grid(u, span[0]) + SIDE * grid(v, span[1]);
            let depth = normal.dot(d);
            if cells[slot].is_none_or(|(z, _)| depth < z) {
                cells[slot] = Some((depth, p))
            }
        }
    }
    let samples: Vec<_> = cells.into_iter().flatten().map(|(_, p)| p).collect();
    (samples.len() >= 3).then_some(samples)
}
pub fn longest(v: Vec3) -> usize {
    if v.x >= v.y && v.x >= v.z {
        0
    } else if v.y >= v.z {
        1
    } else {
        2
    }
}

pub mod contact;

#[repr(C)]
#[derive(Default, Copy, Clone, Debug, PartialEq)]
pub struct Bounds {
    pub lo: Vec3,
    pub hi: Vec3,
}
impl Bounds {
    pub fn extent(self) -> Vec3 {
        self.hi - self.lo
    }
    pub fn centre(self) -> Vec3 {
        (self.lo + self.hi) * 0.5
    }
}

pub mod back;
pub mod hip;
