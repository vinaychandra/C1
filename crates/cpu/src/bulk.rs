//! Native bulk steps commit at most 256 bytes without crossing either page.
//! The owned-memory harness has no hidden aliases: same index uses memmove order.
//! Whole logical ranges are checked before progress; page permissions are checked
//! for each quantum. A later fault preserves earlier writes and the remaining
//! range on the stack. External COPY delegates alias handling and opaque progress
//! to the trusted port instead of assuming distinct bindings mean distinct bytes.
use super::Cpu;
use c1_isa::Fault;
impl Cpu<'_> {
    /// Trusted runtime adapter for per-instance segment state; not an opcode.
    pub fn drop_data_segment(&mut self, index: usize) -> Result<(), String> {
        if index >= self.image.data_segments.len() {
            return Err("invalid data segment".into());
        }
        self.dropped_data.insert(index);
        Ok(())
    }
    /// The last byte must fit in u64, but the exclusive end can be 2^64. Empty ranges still need
    /// a valid endpoint.
    fn bulk_range(
        &self,
        index: usize,
        start: u64,
        len: u64,
        size: u128,
        write: bool,
    ) -> Result<(), Fault> {
        let info = index as u64 | ((if write { 2 } else { 1 }) << 32) | 7 << 41;
        if len != 0 && start.checked_add(len - 1).is_none() {
            return Err(self.fault(0x20, start, info | 2 << 39));
        }
        if u128::from(start) + u128::from(len) > size {
            return Err(self.fault(0x20, start, info));
        }
        Ok(())
    }
    /// Run one bounded chunk. Returning false keeps the PC here, with only the unfinished range
    /// left on the stack.
    pub(super) fn bulk(
        &mut self,
        w: u32,
        memory: Option<&mut dyn super::MemoryAccess>,
    ) -> Result<bool, Fault> {
        let op = w >> 24;
        let ext = op >= 0xc4;
        let kind = if ext { op - 0xc4 } else { op - 0xc1 };
        let raw = if ext {
            self.record(w, 0)?
        } else {
            (w & 0xffffff) as u64
        };
        let (dst, src) = if kind == 0 {
            if raw > u32::MAX as u64 {
                return Err(self.fault(0, w as u64, 0));
            }
            (raw as usize, 0)
        } else if ext {
            ((raw >> 32) as usize, raw as u32 as usize)
        } else {
            ((raw >> 12) as usize, (raw & 4095) as usize)
        };
        let dm = self
            .image
            .memories
            .get(dst)
            .ok_or_else(|| self.fault(0x60, 0, 0x10c59))?;
        let source_wide = if kind == 1 {
            self.image
                .memories
                .get(src)
                .ok_or_else(|| self.fault(0x60, 0, 0x10c59))?
                .wide
        } else {
            false
        };
        self.need(3)?;
        let n = self.stack.len();
        let d = if dm.wide {
            self.stack[n - 3]
        } else {
            self.stack[n - 3] as u32 as u64
        };
        let s = if kind == 0 || source_wide {
            self.stack[n - 2]
        } else {
            self.stack[n - 2] as u32 as u64
        };
        let wide_length = dm.wide && (kind != 1 || source_wide);
        let len = if wide_length {
            self.stack[n - 1]
        } else {
            self.stack[n - 1] as u32 as u64
        };
        let size = |index: usize| -> Result<u128, Fault> {
            if self.external_memory {
                memory
                    .as_ref()
                    .and_then(|m| m.size_pages(index))
                    .map(|p| u128::from(p) << 16)
                    .ok_or_else(|| self.fault(0x60, 0, 0x10c59))
            } else {
                Ok(self.memories[index].len() as u128)
            }
        };
        if kind == 1 {
            self.bulk_range(src, s, len, size(src)?, false)?;
        } else if kind == 2 {
            let data = self
                .image
                .data_segments
                .get(src)
                .ok_or_else(|| self.fault(0x60, 0, 0x10459))?;
            let size = if self.dropped_data.contains(&src) {
                0
            } else {
                data.len() as u128
            };
            self.bulk_range(src, s, len, size, false)?;
        }
        self.bulk_range(dst, d, len, size(dst)?, true)?;
        if len == 0 {
            self.stack.truncate(n - 3);
            return Ok(true);
        }
        if self.external_memory && kind == 1 {
            let (written, complete) = memory.unwrap().bulk_copy(
                super::BulkCopyRequest {
                    pc: self.pc,
                    dst,
                    src,
                    destination: d,
                    source: s,
                    len,
                },
                &mut self.bulk_continuation,
            )?;
            if complete {
                self.stack.truncate(n - 3);
            } else if written != 0 {
                self.stack[n - 3] = d + written;
                self.stack[n - 2] = s + written;
                self.stack[n - 1] = len - written;
            }
            return Ok(complete);
        }
        let backward = kind == 1 && dst == src && d > s && d - s < len;
        let mut count = len.min(256);
        if backward {
            count = count
                .min(((d + len - 1) % 65536) + 1)
                .min(((s + len - 1) % 65536) + 1);
        } else {
            count = count.min(65536 - d % 65536);
            if kind != 0 {
                count = count.min(65536 - s % 65536);
            }
        }
        let delta = if backward { len - count } else { 0 };
        let destination = (d + delta) as usize;
        let source = (s + if kind == 0 { 0 } else { delta }) as usize;
        if self.external_memory {
            let bytes = if kind == 0 {
                vec![s as u8; count as usize]
            } else {
                self.image.data_segments[src][source..source + count as usize].to_vec()
            };
            memory
                .unwrap()
                .bulk_write(self.pc, dst, d + delta, &bytes)?;
        } else {
            if kind == 1 {
                self.binding_permissions(src, source as u64, 1, src as u64 | 1 << 32 | 7 << 41)?;
            }
            self.binding_permissions(dst, destination as u64, 2, dst as u64 | 2 << 32 | 7 << 41)?;
            if kind == 1 {
                self.memory_permissions(
                    src,
                    source as u64,
                    source as u64 + count - 1,
                    1,
                    src as u64 | 1 << 32 | 7 << 41,
                )?;
            }
            self.memory_permissions(
                dst,
                destination as u64,
                destination as u64 + count - 1,
                2,
                dst as u64 | 2 << 32 | 7 << 41,
            )?;
            if kind == 0 {
                self.memories[dst][destination..destination + count as usize].fill(s as u8);
            } else {
                let bytes = if kind == 1 {
                    self.memories[src][source..source + count as usize].to_vec()
                } else {
                    self.image.data_segments[src][source..source + count as usize].to_vec()
                };
                self.memories[dst][destination..destination + count as usize]
                    .copy_from_slice(&bytes);
            }
        }
        if len == count {
            self.stack.truncate(n - 3);
            Ok(true)
        } else {
            self.stack[n - 3] = if backward { d } else { d + count };
            self.stack[n - 2] = if backward || kind == 0 { s } else { s + count };
            self.stack[n - 1] = len - count;
            Ok(false)
        }
    }
}
