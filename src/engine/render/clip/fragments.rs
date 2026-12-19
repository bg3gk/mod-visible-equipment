//! Build the visible pieces of crossing faces from the original vertex data.
//! Do this on the worker. The backend only gets owned bytes.
use glam::Vec3;
use std::sync::{Arc, OnceLock};
use windows::Win32::Graphics::Direct3D11::ID3D11Buffer;

/// BG3's packed UV0 channel is one RG16_FLOAT. Older machines can use
/// the nearest source corner without executing half conversion instructions.
#[target_feature(enable = "f16c")]
unsafe fn uv(uvs: [i32; 3], weights: Vec3) -> [u8; 4] {
    use std::arch::x86_64::*;
    let [a, b, c] = uvs.map(|bits| _mm_cvtph_ps(_mm_cvtsi32_si128(bits)));
    let weighted = _mm_add_ps(
        _mm_add_ps(
            _mm_mul_ps(a, _mm_set1_ps(weights.x)),
            _mm_mul_ps(b, _mm_set1_ps(weights.y)),
        ),
        _mm_mul_ps(c, _mm_set1_ps(weights.z)),
    );
    _mm_cvtsi128_si32(_mm_cvtps_ph::<_MM_FROUND_TO_NEAREST_INT>(weighted)).to_le_bytes()
}

pub(super) struct Layout {
    pub first: usize,
    pub count: usize,
    pub stream: usize,
    pub stride: usize,
    pub width: usize,
    pub split: bool,
}
/// Materialize graphics state only after the client accepts the CPU answer.
pub(super) struct Fragments {
    data: Arc<Vertices>,
    pub dx11: OnceLock<Option<ID3D11Buffer>>,
}
impl Fragments {
    pub fn new(data: Arc<Vertices>) -> Self {
        Self {
            data,
            dx11: OnceLock::new(),
        }
    }
}
impl std::ops::Deref for Fragments {
    type Target = Vertices;
    fn deref(&self) -> &Vertices {
        &self.data
    }
}

pub(super) struct Vertices {
    pub bytes: Vec<u8>,
    pub stride: u32,
    pub uv_offset: u32,
    pub original: Vec<u32>,
}
impl Vertices {
    pub fn count(&self) -> u32 {
        if self.uv_offset > 0 {
            self.uv_offset / self.stride
        } else {
            self.bytes.len() as u32 / self.stride
        }
    }
    pub fn interpolate(
        part: &Layout,
        streams: &[Vec<u8>],
        cuts: &[(usize, Vec3)],
        attributes: &[[u8; 6]],
    ) -> Option<Self> {
        let stride = part.stride;
        let width = part.width;
        let v = streams.get(part.stream)?;
        let i = streams.get(part.stream + 1)?;
        if !(12..=512).contains(&stride) {
            return None;
        }
        let split = part.split;
        let aux = if split {
            let data = streams.get(part.stream + 2)?;
            if data.len() != v.len() / stride * 4 {
                return None;
            }
            data.as_slice()
        } else {
            &[]
        };
        if cuts.is_empty()
            || !cuts.len().is_multiple_of(3)
            || !matches!(width, 2 | 4)
            || attributes.first() != Some(&[u8::from(split), 1, 0, 0, 0, 3])
        {
            return None;
        }
        let bytes_len = cuts.len().checked_mul(stride)?;
        if bytes_len + if split { cuts.len() * 4 } else { 0 } > 512 * 1024 {
            return None;
        }
        let mut bytes = Vec::with_capacity(bytes_len);
        let mut uvs = Vec::new();
        let mut original = Vec::new();
        for &(triangle, weights) in cuts {
            if triangle >= part.count / 3 || !weights.is_finite() {
                return None;
            }
            let first = triangle as u32 * 3;
            if original.last() != Some(&first) {
                original.push(first)
            }
            let source = |j: usize| -> Option<usize> {
                let start = (3 * triangle + j) * width;
                let id = if width == 2 {
                    u16::from_le_bytes(i.get(start..start + 2)?.try_into().ok()?) as usize
                } else {
                    u32::from_le_bytes(i.get(start..start + 4)?.try_into().ok()?) as usize
                };
                (id < v.len() / stride).then_some(id)
            };
            let ids = [source(0)?, source(1)?, source(2)?];
            let corners = ids.map(|id| &v[id * stride..(id + 1) * stride]);
            if split {
                let tex =
                    ids.map(|id| i32::from_le_bytes(aux[id * 4..id * 4 + 4].try_into().unwrap()));
                uvs.extend(if std::is_x86_feature_detected!("f16c") {
                    unsafe { uv(tex, weights) }
                } else {
                    tex[weights.max_position()].to_le_bytes()
                });
            }
            let base = bytes.len();
            bytes.extend_from_slice(corners[weights.max_position()]);
            // Preserve discrete channels. Interpolate packed float channels
            // only for layouts with a known scalar representation.
            let mut offset = 0;
            for a in attributes.iter().filter(|a| a[0] == u8::from(split)) {
                if a[4] == 6 && a[5] == 4 {
                    offset += 8;
                    continue;
                }
                if a[4] == 3 && a[5] == 2 {
                    let end = offset + 4;
                    if end > stride {
                        return None;
                    }
                    if std::is_x86_feature_detected!("f16c") {
                        let c =
                            corners.map(|v| i32::from_le_bytes(v[offset..end].try_into().unwrap()));
                        bytes[base + offset..base + end]
                            .copy_from_slice(&unsafe { uv(c, weights) });
                    }
                    offset = end;
                    continue;
                }
                if a[4] != 0 || !(1..=4).contains(&a[5]) {
                    break;
                }
                let end = offset + a[5] as usize * 4;
                if end > stride {
                    return None;
                }
                for k in (offset..end).step_by(4) {
                    let c = corners.map(|v| f32::from_le_bytes(v[k..k + 4].try_into().unwrap()));
                    let value = Vec3::from_array(c).dot(weights);
                    if !value.is_finite() {
                        return None;
                    }
                    bytes[base + k..base + k + 4].copy_from_slice(&value.to_le_bytes());
                }
                offset = end;
            }
        }
        bytes.extend(uvs);
        Some(Self {
            uv_offset: if split { bytes_len as u32 } else { 0 },
            bytes,
            stride: stride as u32,
            original,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_positions_and_material_have_equal_vertex_counts() {
        let part = Layout {
            first: 0,
            stream: 0,
            stride: 20,
            width: 2,
            split: true,
            count: 3,
        };
        let attrs = [[1, 1, 0, 0, 0, 3], [1, 3, 0, 0, 6, 4], [0, 2, 0, 0, 3, 2]];
        let streams = [
            vec![0; 60],
            vec![1, 0, 0, 0, 2, 0],
            vec![0, 0, 0, 0, 0, 60, 0, 0, 0, 0, 0, 60],
        ];
        let cut = [(0, Vec3::X), (0, Vec3::Y), (0, Vec3::Z)];
        let f = Vertices::interpolate(&part, &streams, &cut, &attrs).unwrap();
        assert_eq!(f.uv_offset, 60);
        assert_eq!(f.count(), 3);
        assert_eq!(&f.bytes[60..], &[0, 60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 60]);
    }
    #[test]
    fn packed_uv_interpolation() {
        if std::is_x86_feature_detected!("f16c") {
            let result = unsafe { uv([0, 0x3c00, 0x3c000000], Vec3::new(0.25, 0.5, 0.25)) };
            assert_eq!(result, [0, 0x38, 0, 0x34]);
        }
    }
    #[test]
    fn barycentric_cuts_retain_source_layout_and_validate_indices() {
        let mut part = Layout {
            first: 7,
            stream: 2,
            split: false,
            stride: 24,
            width: 2,
            count: 3,
        };
        let mut raw = Vec::new();
        for (v, tag) in [(Vec3::X, 45u32), (Vec3::Y, 23), (Vec3::Z, 89)] {
            for d in [v.x, v.y, v.z, v.x, v.z] {
                raw.extend(d.to_le_bytes());
            }
            raw.extend(tag.to_le_bytes());
        }
        let mut streams = [vec![], vec![], raw, vec![1, 0, 0, 0, 2, 0]];
        let attrs = [[0, 1, 0, 0, 0, 3], [0, 5, 0, 0, 0, 2], [0, 6, 0, 0, 8, 4]];
        let cut = [
            (0, Vec3::new(0.5, 0.375, 0.125)),
            (0, Vec3::Y),
            (0, Vec3::Z),
        ];
        let check = |part: &Layout, streams: &[Vec<u8>]| {
            let f = Vertices::interpolate(part, streams, &cut, &attrs).unwrap();
            assert_eq!(f.count(), 3);
            let result: Vec<_> = f.bytes[..20]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| f32::from_le_bytes(*v))
                .collect();
            assert_eq!(result, [0.375, 0.5, 0.125, 0.375, 0.125]);
            assert_eq!(f.bytes[20], 23);
        };
        check(&part, &streams);
        part.width = 4;
        streams[3] = vec![1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0];
        check(&part, &streams);
        streams[3][8] = 4;
        assert!(Vertices::interpolate(&part, &streams, &cut, &attrs).is_none());
    }
}
