//! Run-length encode repeated bytes as `(count, byte)` pairs.

const TEXT: &[u8] = b"AAAABBBCCDAAAA";

/// Encode at most `input` bytes and return the encoded size (14 gives 10).
pub fn run(input: u32) -> u32 {
    let end = (input as usize).min(TEXT.len());
    // In the worst case each byte is its own run and takes two output bytes.
    let mut encoded = [0u8; 2 * TEXT.len()];
    let (mut start, mut written) = (0, 0);
    while start < end {
        let byte = TEXT[start];
        let mut count = 1u8;
        while count < u8::MAX {
            let next = start + usize::from(count);
            if next == end || TEXT[next] != byte {
                break;
            }
            count += 1;
        }
        // Each pair consumes at least one input byte, so both slots fit.
        // Volatile stores leave the encoded pairs visible in linear memory.
        unsafe {
            core::ptr::write_volatile(&mut encoded[written], count);
            core::ptr::write_volatile(&mut encoded[written + 1], byte);
        }
        start += usize::from(count);
        written += 2;
    }
    written as u32
}
