use super::Cpu;
use c1_isa::Fault;
impl Cpu<'_> {
    pub(super) fn global(&mut self, w: u32) -> Result<(), Fault> {
        let op = w >> 24;
        let ext = op >= 0x30;
        let raw = if ext {
            self.record(w, 0)?
        } else {
            (w & 0xffffff) as u64
        };
        let bit = if ext { 63 } else { 23 };
        let wide = raw >> bit != 0;
        let mut offset = raw & ((1u64 << bit) - 1);
        if op & 2 != 0 {
            if !offset.is_multiple_of(8) {
                return Err(self.fault(0x60, 0, 0x60659));
            }
            offset = *self
                .config
                .global_bindings
                .get(&offset)
                .ok_or_else(|| self.fault(0x60, 0, 0x10659))?;
        }
        let width = if wide { 8 } else { 4 };
        let transfer =
            (if op & 1 == 0 { 1 } else { 2 }) | ((if wide { 3 } else { 2 }) << 3) | 1 << 6 | 6 << 8;
        if !offset.is_multiple_of(width) {
            return Err(self.fault(0x60, 0, transfer | 6 << 16));
        }
        let index =
            usize::try_from(offset / 8).map_err(|_| self.fault(0x60, 0, transfer | 1 << 16))?;
        let old = *self
            .globals
            .get(index)
            .ok_or_else(|| self.fault(0x60, 0, transfer | 1 << 16))?;
        let shift = (offset % 8) * 8;
        let mask = if wide { u64::MAX } else { u32::MAX as u64 };
        if op & 1 == 0 {
            self.stack.push((old >> shift) & mask);
        } else {
            self.need(1)?;
            let value = *self.stack.last().unwrap();
            self.globals[index] = (old & !(mask << shift)) | ((value & mask) << shift);
            self.stack.pop();
        }
        Ok(())
    }
    pub(super) fn table_publish(&mut self, w: u32) -> Result<(), Fault> {
        if !self.config.trusted_table_growth {
            return Err(self.fault(0, w as u64, 0));
        }
        let op = w >> 24;
        let index = if op >= 0x5d {
            self.record(w, 0)?
        } else {
            (w & 0xffffff) as u64
        };
        let table = self
            .tables
            .get(index as usize)
            .ok_or_else(|| self.fault(0x60, 0, 0x10959))?;
        let publish = op == 0x3f || op == 0x5e;
        self.need(if publish { 1 } else { 2 })?;
        let n = self.stack.len();
        let raw = self.stack[n - if publish { 1 } else { 2 }];
        let value = if self.image.tables[index as usize].wide {
            raw
        } else {
            raw as u32 as u64
        };
        if publish {
            if value < self.table_sizes[index as usize] as u64 || value > table.len() as u64 {
                return Err(self.fault(0x40, value, index));
            }
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
            self.table_sizes[index as usize] = value as usize;
            self.stack.pop();
        } else {
            if value >= table.len() as u64 {
                return Err(self.fault(0x40, value, index));
            }
            self.tables[index as usize][value as usize] = self.stack[n - 1];
            self.stack.truncate(n - 2);
        }
        Ok(())
    }
    pub(super) fn table_or_size(&mut self, w: u32) -> Result<(), Fault> {
        let op = w >> 24;
        let ext = op >= 0x30;
        let index = if ext {
            self.record(w, 0)?
        } else {
            (w & 0xffffff) as u64
        };
        let op = if ext { op - 0x10 } else { op };
        if op == 0x2b {
            if index > u32::MAX as u64 {
                return Err(self.fault(0, w as u64, 0));
            }
            let m = self
                .memories
                .get(index as usize)
                .ok_or_else(|| self.fault(0x60, 0, 0x10c59))?;
            self.stack.push((m.len() / 65536) as u64);
            return Ok(());
        }
        let t = self
            .tables
            .get(index as usize)
            .ok_or_else(|| self.fault(0x60, 0, 0x10959))?;
        if op == 0x2a {
            self.stack.push(self.table_sizes[index as usize] as u64);
            return Ok(());
        }
        let set = op == 0x29;
        self.need(if set { 2 } else { 1 })?;
        let n = self.stack.len();
        let raw = self.stack[n - if set { 2 } else { 1 }];
        let element = if self.image.tables[index as usize].wide {
            raw
        } else {
            raw as u32 as u64
        };
        if element >= self.table_sizes[index as usize] as u64 {
            return Err(self.fault(0x40, element, index));
        }
        if set {
            self.tables[index as usize][element as usize] = self.stack[n - 1];
            self.stack.truncate(n - 2);
        } else {
            self.stack[n - 1] = t[element as usize];
        }
        Ok(())
    }
}
