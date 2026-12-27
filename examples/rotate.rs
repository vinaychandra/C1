//! Step through a left rotation: bits that leave the top wrap to the bottom.

/// Try `5, 3` for `40`, then change the step count to `1` for `10`.
pub fn run(bits: i32, steps: i32) -> i32 {
    bits.rotate_left(steps as u32)
}
