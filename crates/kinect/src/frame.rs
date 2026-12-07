//! The Xbox 360 skeleton frame (NUI_SKELETON_FRAME) as the game builds it, big-endian. Layout
//! from xenia-kinect2's xam_nui.cc (LogSkeletons, XamNuiIdentityOnFrame), which reads the frame
//! the game sends; see docs/superpowers/specs/2026-12-07-kinect-nativo-design.md.

pub const FRAME_SIZE: usize = 0xAB0;
pub const SKELETON_SIZE: usize = 0x1C0;
pub const SKELETONS_OFFSET: usize = 0x30;
pub const VERSION: u32 = 5;
/// Always this value in the game's frames; meaning not confirmed yet (part 3).
pub const HEADER_08: u32 = 0x511C;

/// The 20 Kinect joints, in the order of the frame.
pub mod joint {
    pub const HIP_CENTER: usize = 0;
    pub const SPINE: usize = 1;
    pub const SHOULDER_CENTER: usize = 2;
    pub const HEAD: usize = 3;
    pub const SHOULDER_L: usize = 4;
    pub const ELBOW_L: usize = 5;
    pub const WRIST_L: usize = 6;
    pub const HAND_L: usize = 7;
    pub const SHOULDER_R: usize = 8;
    pub const ELBOW_R: usize = 9;
    pub const WRIST_R: usize = 10;
    pub const HAND_R: usize = 11;
    pub const HIP_L: usize = 12;
    pub const KNEE_L: usize = 13;
    pub const ANKLE_L: usize = 14;
    pub const FOOT_L: usize = 15;
    pub const HIP_R: usize = 16;
    pub const KNEE_R: usize = 17;
    pub const ANKLE_R: usize = 18;
    pub const FOOT_R: usize = 19;
}

/// One skeleton slot. Positions in metres, Kinect camera space. `state`: 0 empty, 2 tracked;
/// `joint_states`: 0 not tracked, 1 inferred, 2 tracked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Skeleton {
    pub state: u32,
    pub tracking_id: u32,
    pub enrollment: u32,
    pub user: u32,
    pub position: [f32; 3],
    pub joints: [[f32; 3]; 20],
    pub joint_states: [u32; 20],
}

/// One frame: floor plane (a, b, c, d), gravity normal and the Kinect's 6 skeleton slots.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkeletonFrame {
    pub floor: [f32; 4],
    pub gravity: [f32; 4],
    pub skeletons: [Skeleton; 6],
}

impl SkeletonFrame {
    /// The frame as the game lays it out in memory (big-endian). Fields whose meaning is not
    /// confirmed are 0; an empty slot is all zeros.
    pub fn to_xbox_bytes(&self) -> [u8; FRAME_SIZE] {
        let mut b = [0u8; FRAME_SIZE];
        let mut put = |o: usize, v: [u8; 4]| b[o..o + 4].copy_from_slice(&v);
        put(0x04, VERSION.to_be_bytes());
        put(0x08, HEADER_08.to_be_bytes());
        for i in 0..4 {
            put(0x10 + i * 4, self.floor[i].to_be_bytes());
            put(0x20 + i * 4, self.gravity[i].to_be_bytes());
        }
        for (slot, s) in self
            .skeletons
            .iter()
            .enumerate()
            .filter(|(_, s)| s.state != 0)
        {
            let r = SKELETONS_OFFSET + slot * SKELETON_SIZE;
            let mut vec4 = |o: usize, p: [f32; 3]| {
                for (i, v) in p.into_iter().chain([1.0]).enumerate() {
                    put(o + i * 4, v.to_be_bytes());
                }
            };
            vec4(r + 0x10, s.position);
            for (j, p) in s.joints.iter().enumerate() {
                vec4(r + 0x20 + j * 16, *p);
            }
            put(r, s.state.to_be_bytes());
            put(r + 0x04, s.tracking_id.to_be_bytes());
            put(r + 0x08, s.enrollment.to_be_bytes());
            put(r + 0x0C, s.user.to_be_bytes());
            for (j, st) in s.joint_states.iter().enumerate() {
                put(r + 0x160 + j * 4, st.to_be_bytes());
            }
        }
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], o: usize) -> u32 {
        u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
    }
    fn f32_at(b: &[u8], o: usize) -> f32 {
        f32::from_be_bytes(b[o..o + 4].try_into().unwrap())
    }

    #[test]
    fn empty_frame_is_0xab0_bytes_with_header() {
        let b = SkeletonFrame::default().to_xbox_bytes();
        assert_eq!(b.len(), 0xAB0);
        assert_eq!(u32_at(&b, 0x04), 5);
        assert_eq!(u32_at(&b, 0x08), 0x511C);
        assert!(b[0x30..].iter().all(|&x| x == 0));
    }

    #[test]
    fn tracked_skeleton_lands_at_its_offsets() {
        let mut f = SkeletonFrame {
            floor: [0.0, 1.0, 0.0, 0.8],
            gravity: [0.0, -1.0, 0.0, 0.0],
            ..Default::default()
        };
        let s = &mut f.skeletons[1];
        s.state = 2;
        s.tracking_id = 7;
        s.enrollment = 0xFFFF_FFFF;
        s.position = [0.1, 0.2, 2.5];
        s.joints[joint::HEAD] = [1.0, 2.0, 3.0];
        s.joint_states[joint::FOOT_R] = 1;
        let b = f.to_xbox_bytes();
        let r = 0x30 + 0x1C0;
        assert_eq!(f32_at(&b, 0x1C), 0.8);
        assert_eq!(f32_at(&b, 0x24), -1.0);
        assert_eq!(u32_at(&b, r), 2);
        assert_eq!(u32_at(&b, r + 4), 7);
        assert_eq!(u32_at(&b, r + 8), 0xFFFF_FFFF);
        assert_eq!(
            [
                f32_at(&b, r + 0x10),
                f32_at(&b, r + 0x18),
                f32_at(&b, r + 0x1C)
            ],
            [0.1, 2.5, 1.0]
        );
        let head = r + 0x20 + 3 * 16;
        assert_eq!(
            [
                f32_at(&b, head),
                f32_at(&b, head + 4),
                f32_at(&b, head + 8),
                f32_at(&b, head + 12)
            ],
            [1.0, 2.0, 3.0, 1.0]
        );
        assert_eq!(u32_at(&b, r + 0x160 + 19 * 4), 1);
        assert!(b[0x30..r].iter().all(|&x| x == 0), "slot 0 stays empty");
        assert!(b[r + 0x1B0..r + 0x1C0].iter().all(|&x| x == 0));
    }
}
