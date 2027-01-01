//! A tiny key/value store with fixed-size rows and linear key lookup.

struct Store {
    rows: [[u32; 2]; 3], // Each row is [key, value]; key zero marks an empty slot.
}

impl Store {
    /// Find an occupied row by key, not by its position in the table.
    fn find(&self, key: u32) -> Option<usize> {
        if key == 0 {
            return None;
        }
        self.rows.iter().position(|row| {
            // SAFETY: the reference points to an initialized key. Read the live table.
            unsafe { core::ptr::read_volatile(&row[0]) == key }
        })
    }

    /// Return the value if the key is present.
    fn get(&self, key: u32) -> Option<u32> {
        let i = self.find(key)?;
        // SAFETY: find returns a valid row index and both fields are initialized.
        Some(unsafe { core::ptr::read_volatile(&self.rows[i][1]) })
    }

    /// Replace the value of an existing key, leaving other rows unchanged.
    fn update(&mut self, key: u32, value: u32) {
        if let Some(i) = self.find(key) {
            // SAFETY: find returns a valid row index. Keep the write visible in the Lab.
            unsafe { core::ptr::write_volatile(&mut self.rows[i][1], value) };
        }
    }

    /// Remove a row by clearing its key and value.
    fn delete(&mut self, key: u32) {
        if let Some(i) = self.find(key) {
            // SAFETY: find returns a valid row index. Keep the write visible in the Lab.
            unsafe { core::ptr::write_volatile(&mut self.rows[i], [0, 0]) };
        }
    }
}

/// Update key 7, delete key 9, then look up `input`. Missing keys return zero.
pub fn run(input: u32) -> u32 {
    let mut store = Store {
        rows: [[3, 12], [7, 20], [9, 30]],
    };
    store.update(7, 25);
    store.delete(9);
    store.get(input).unwrap_or(0)
}
