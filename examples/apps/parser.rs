//! Parse decimal CSV fields, then divide their sum by the caller's divisor.

const CSV: &[u8] = b"12,7,31,10";

/// Return a scaled sum (3 gives 20). Zero means a divisor of one.
pub fn run(input: u32) -> u32 {
    let mut parsed = [0u32; CSV.len() + 1];
    let (mut field, mut value, mut sum) = (0, 0u32, 0u32);
    let mut have_digit = false;
    for i in 0..=CSV.len() {
        let byte = if i == CSV.len() {
            b',' // Finish the last field without a trailing comma in the input.
        } else {
            // SAFETY: i is in bounds; read the input at run time in the Lab.
            unsafe { core::ptr::read_volatile(&CSV[i]) }
        };
        match byte {
            b'0'..=b'9' => {
                value = value
                    .saturating_mul(10)
                    .saturating_add(u32::from(byte - b'0'));
                have_digit = true;
            }
            b',' if have_digit => {
                // A field ends at most once per byte (including the final sentinel).
                // The volatile store keeps the decoded row visible in linear memory.
                unsafe { core::ptr::write_volatile(&mut parsed[field], value) };
                field += 1;
                sum = sum.saturating_add(value);
                value = 0;
                have_digit = false;
            }
            _ => return 0, // Reject nondecimal bytes and empty fields.
        }
    }
    sum / input.max(1)
}
