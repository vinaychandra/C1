//! Reset descriptor and boot-information validation against protected provisioning.
//!
//! [`validate_descriptor`] checks the reset address before reading a snapshot,
//! then compares registers and the initial operand slot with [`BootProvision`].
//! [`validate_header`] checks binding-0 offsets, resource-map coverage and translated
//! physical backing against [`BootPlacement`]. The map describes resources; it
//! does not grant access to them. [`Devices::check_boot`] combines both checks and
//! contains the core on failure, leaving context installation to the trusted adapter.

use super::{CONTROL_BASE, Devices, banks::controller_extent};
use std::ops::Range;

/// Exclusive end of the physical RAM window; also the size of the device window.
const RAM_END: u64 = 1 << 40;
/// Required device-bank alignment and minimum extent, in bytes.
const PAGE: u64 = 0x10000;
/// Minimum supported boot-header size in bytes.
const HEADER_SIZE: u64 = 256;
/// Minimum resource-map entry size and stride granularity in bytes.
const ENTRY_SIZE: u64 = 32;
/// Reset descriptor size and required physical alignment in bytes.
const DESCRIPTOR_SIZE: u64 = 128;

/// Boot rejection stage, encoded as a fatal containment reason.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum BootError {
    /// Descriptor address is misaligned, out of RAM or different from provisioning.
    DescriptorAddress = 0x08,
    /// The trusted reader could not supply the full descriptor snapshot.
    DescriptorRead = 0x09,
    /// Descriptor state, initial operand slot or boot information failed validation.
    State = 0x0a,
}

/// Trusted platform description against which the advertised banks are checked.
#[derive(Clone, Copy, Debug)]
pub struct BootPlacement {
    /// Trusted physical base of the interrupt-controller bank.
    pub controller_base: u64,
    /// Trusted physical base of the timer bank.
    pub timer_base: u64,
    /// Controller source ID wired to the timer.
    pub timer_source: u32,
    /// Largest source ID, used to validate the controller's complete extent.
    pub max_source_id: u32,
}

/// The platform vouches for these exact resident stack extents, the admitted entry and MCP,
/// and a fresh context identity. It separately supplies ready, disjoint bindings 0/1/2,
/// excludes writable aliases, and drains pre-reset CPU activity before reading boot input.
#[derive(Clone, Debug)]
pub struct BootProvision {
    /// Exact physical reset-descriptor address approved by the provider.
    pub descriptor_address: u64,
    /// Admitted physical entry instruction address.
    pub pc: u64,
    /// Admitted physical module-context pointer.
    pub mcp: u64,
    /// Resident half-open operand-stack byte extent.
    pub operand: Range<u64>,
    /// Resident half-open call-stack byte extent, with room for a 24-byte frame.
    pub call: Range<u64>,
    /// Fresh context lifetime identity supplied by the provider.
    pub context: u64,
    /// Binding-0 byte offset expected in the initial operand slot.
    pub header_offset: u64,
}

/// Validated initial register state ready for installation by the trusted adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BootEntry {
    /// Physical entry instruction address, aligned to four bytes.
    pub pc: u64,
    /// Physical module-context pointer, aligned to 64 bytes.
    pub mcp: u64,
    /// Operand-stack pointer immediately after the initial header-offset word.
    pub sp: u64,
    /// Initial frame pointer, equal to the operand-stack base.
    pub fp: u64,
    /// Inclusive operand-stack base address.
    pub sb: u64,
    /// Exclusive operand-stack limit address.
    pub sl: u64,
    /// Empty call-stack pointer, equal to its base.
    pub csp: u64,
    /// Inclusive call-stack base address.
    pub csb: u64,
    /// Exclusive call-stack limit address.
    pub csl: u64,
    /// Validated context lifetime identity.
    pub context: u64,
    /// Binding-0 byte offset read from the initial operand slot.
    pub header_offset: u64,
}

/// Map descriptions are informational only, not bank rights or RAM bindings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceRegion {
    /// Inclusive physical start address.
    pub base: u64,
    /// Nonzero region length in bytes.
    pub bytes: u64,
    /// Encoded kind, usage and cacheability, retaining unknown attribute bits.
    pub attributes: u64,
}

impl ResourceRegion {
    /// Low-byte resource classification; unknown kinds confer no boot-storage rights.
    pub fn kind(self) -> u8 {
        self.attributes as u8
    }
    /// Usage classification from attribute bits 8 through 15.
    pub fn usage(self) -> u8 {
        (self.attributes >> 8) as u8
    }
    /// Whether attribute bit 16 advertises cacheable storage.
    pub fn cacheable(self) -> bool {
        self.attributes & (1 << 16) != 0
    }
    /// Accept RAM with ordinary/boot usage or ordinary ROM as boot-information backing.
    fn boot_storage(self) -> bool {
        matches!((self.kind(), self.usage()), (1, 0 | 2) | (2, 0))
    }
}

/// Borrowed, validated boot information with decoded placement and iterable map entries.
#[derive(Debug)]
pub struct BootHeader<'a> {
    /// Header byte offset within read-only binding 0.
    pub offset: u64,
    /// Compatible minor format version; the major version has been checked as two.
    pub minor: u32,
    /// Validated physical interrupt-controller base.
    pub controller_base: u64,
    /// Validated physical timer-bank base.
    pub timer_base: u64,
    /// Validated timer interrupt source ID.
    pub timer_source: u32,
    /// Complete map storage, including extension bytes in each stride.
    map: &'a [u8],
    /// Validated map-entry spacing in bytes.
    stride: usize,
    /// Opaque boot payload borrowed from binding 0.
    data: &'a [u8],
    /// Physical header, map and payload extents after trusted translation.
    backing: [Range<u64>; 3],
}

impl<'a> BootHeader<'a> {
    /// Iterate advertised physical regions, skipping any compatible entry extension bytes.
    pub fn regions(&self) -> impl ExactSizeIterator<Item = ResourceRegion> + '_ {
        self.map
            .chunks_exact(self.stride)
            .map(|entry| ResourceRegion {
                base: word(entry, 0),
                bytes: word(entry, 8),
                attributes: word(entry, 16),
            })
    }

    /// Borrow the opaque boot payload without interpreting or copying it.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Require gap-free coverage by allowed regions with identical defined attributes.
    fn covers(&self, extent: &Range<u64>, allowed: impl Fn(ResourceRegion) -> bool) -> bool {
        let mut cursor = extent.start;
        let mut attributes = None;
        for region in self.regions() {
            if cursor == extent.end {
                break;
            }
            // Region extents are checked before calling this routine.
            let end = region.base + region.bytes;
            if end <= cursor {
                continue;
            }
            let defined = region.attributes & 0x1ffff;
            if region.base > cursor || !allowed(region) || attributes.is_some_and(|a| a != defined)
            {
                return false;
            }
            attributes = Some(defined);
            cursor = end.min(extent.end);
        }
        cursor == extent.end
    }
}

/// Decode a little-endian word whose full extent was checked by the caller.
fn word(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("validated word extent"),
    )
}

/// Form a half-open byte extent, rejecting address overflow.
fn range(base: u64, len: u64) -> Option<Range<u64>> {
    Some(base..base.checked_add(len)?)
}

/// Test shared bytes; empty ranges and merely adjacent extents do not overlap.
fn overlaps(a: &Range<u64>, b: &Range<u64>) -> bool {
    !a.is_empty() && !b.is_empty() && a.start < b.end && b.start < a.end
}

/// Check every pair of extents for overlap without requiring sorted input.
fn disjoint(ranges: &[Range<u64>]) -> bool {
    ranges
        .iter()
        .enumerate()
        .all(|(i, a)| ranges[..i].iter().all(|b| !overlaps(a, b)))
}

/// Borrow a complete logical extent only when host indices and slice bounds permit it.
fn slice<'a>(bytes: &'a [u8], r: &Range<u64>) -> Option<&'a [u8]> {
    bytes.get(usize::try_from(r.start).ok()?..usize::try_from(r.end).ok()?)
}

/// Require a checked extent to lie wholly in the RAM window or device window.
fn physical(extent: &Range<u64>) -> bool {
    extent.end <= RAM_END || (extent.start >= CONTROL_BASE && extent.end <= CONTROL_BASE + RAM_END)
}

/// Validate the boot formats using bytes from read-only binding 0. The trusted translator
/// callback resolves *each entire* logical extent to contiguous physical backing, not merely
/// its first page. The header, map and opaque data may be in different physical ranges.
/// Compatible newer minors and unknown reserved fields do not affect interpretation.
pub fn validate_header(
    info: &[u8],
    offset: u64,
    placement: BootPlacement,
    backing: impl FnMut(Range<u64>) -> Option<u64>,
) -> Result<BootHeader<'_>, BootError> {
    parse_header(info, offset, placement, backing).ok_or(BootError::State)
}

/// Validate format, placement, translated extents and map coverage before exposing views.
fn parse_header(
    info: &[u8],
    offset: u64,
    p: BootPlacement,
    mut backing: impl FnMut(Range<u64>) -> Option<u64>,
) -> Option<BootHeader<'_>> {
    if !offset.is_multiple_of(64) {
        return None;
    }
    let bytes = slice(info, &range(offset, HEADER_SIZE)?)?;
    let version = word(bytes, 8);
    let header_size = word(bytes, 16);
    if bytes.get(..8)? != b"WASMBOOT" || version >> 32 != 2 || header_size < HEADER_SIZE {
        return None;
    }
    if word(bytes, 64) != p.controller_base
        || word(bytes, 72) != p.timer_base
        || word(bytes, 80) != u64::from(p.timer_source)
        || p.timer_source > p.max_source_id
    {
        return None;
    }
    let devices = [
        range(p.controller_base, controller_extent(p.max_source_id))?,
        range(p.timer_base, PAGE)?,
        range(CONTROL_BASE, PAGE)?,
    ];
    if !disjoint(&devices)
        || !devices
            .iter()
            .all(|r| r.start >= CONTROL_BASE && r.start.is_multiple_of(PAGE) && physical(r))
    {
        return None;
    }

    let (map_start, count, stride) = (word(bytes, 128), word(bytes, 136), word(bytes, 144));
    if stride < ENTRY_SIZE
        || !stride.is_multiple_of(ENTRY_SIZE)
        || !map_start.is_multiple_of(ENTRY_SIZE)
    {
        return None;
    }
    let data_len = word(bytes, 200);
    let data_start = if data_len == 0 { 0 } else { word(bytes, 192) };
    let ranges = [
        range(offset, header_size)?,
        range(map_start, count.checked_mul(stride)?)?,
        range(data_start, data_len)?,
    ];
    if !disjoint(&ranges) {
        return None;
    }
    let mut resolved = [0..0, 0..0, 0..0];
    for (i, r) in ranges.iter().enumerate() {
        slice(info, r)?;
        if r.is_empty() {
            continue;
        }
        let base = backing(r.clone())?;
        let phys = range(base, r.end - r.start)?;
        if phys.end > RAM_END || !base.is_multiple_of([64, ENTRY_SIZE, 1][i]) {
            return None;
        }
        resolved[i] = phys;
    }
    if !disjoint(&resolved) {
        return None;
    }
    let h = BootHeader {
        offset,
        minor: version as u32,
        controller_base: p.controller_base,
        timer_base: p.timer_base,
        timer_source: p.timer_source,
        map: slice(info, &ranges[1])?,
        stride: usize::try_from(stride).ok()?,
        data: slice(info, &ranges[2])?,
        backing: resolved,
    };
    let mut end = 0;
    for region in h.regions() {
        let extent = range(region.base, region.bytes)?;
        if region.bytes == 0 || region.base < end || !physical(&extent) {
            return None;
        }
        match region.kind() {
            0 => return None,
            1 | 2 if extent.end > RAM_END => return None,
            2 if region.usage() != 0 => return None,
            3 if region.usage() != 0 || region.cacheable() || region.base < CONTROL_BASE => {
                return None;
            }
            _ => (), // Unknown classifications confer no use rights.
        }
        end = extent.end;
    }
    if !h
        .backing
        .iter()
        .all(|r| h.covers(r, ResourceRegion::boot_storage))
        || !devices
            .iter()
            .all(|r| h.covers(r, |region| region.kind() == 3))
    {
        return None;
    }
    Some(h)
}

/// Validate descriptor address, read the exact descriptor snapshot, then validate the state.
/// `read` is trusted and must report success only if it filled the supplied buffer completely.
pub fn validate_descriptor(
    address: u64,
    p: &BootProvision,
    mut read: impl FnMut(u64, &mut [u8]) -> bool,
) -> Result<BootEntry, BootError> {
    let desc = range(address, DESCRIPTOR_SIZE).ok_or(BootError::DescriptorAddress)?;
    if !address.is_multiple_of(DESCRIPTOR_SIZE)
        || address != p.descriptor_address
        || desc.end > RAM_END
    {
        return Err(BootError::DescriptorAddress);
    }
    let mut bytes = [0; DESCRIPTOR_SIZE as usize];
    if !read(address, &mut bytes) {
        return Err(BootError::DescriptorRead);
    }
    let [pc, mcp, sp, fp, sb, sl, csp, csb, csl, context] =
        std::array::from_fn(|i| word(&bytes, i * 8));
    let code = range(pc, 4).ok_or(BootError::State)?;
    let module = range(mcp, 64).ok_or(BootError::State)?;
    if bytes[0x50..].iter().any(|&b| b != 0)
        || (pc, mcp, context) != (p.pc, p.mcp, p.context)
        || !pc.is_multiple_of(4)
        || !mcp.is_multiple_of(64)
        || code.end > RAM_END
        || module.end > RAM_END
        || (sb..sl) != p.operand
        || (csb..csl) != p.call
        || [sb, sl, csb, csl].iter().any(|&a| !a.is_multiple_of(8))
        || fp != sb
        || sb.checked_add(8) != Some(sp)
        || sp > sl
        || csp != csb
        || csl.checked_sub(csb).is_none_or(|n| n < 24)
        || sl > RAM_END
        || csl > RAM_END
        || !disjoint(&[desc, code, module, sb..sl, csb..csl])
    {
        return Err(BootError::State);
    }
    let mut slot = [0; 8];
    if !read(sb, &mut slot) || u64::from_le_bytes(slot) != p.header_offset {
        return Err(BootError::State);
    }
    Ok(BootEntry {
        pc,
        mcp,
        sp,
        fp,
        sb,
        sl,
        csp,
        csb,
        csl,
        context,
        header_offset: p.header_offset,
    })
}

impl Devices {
    /// Validate reset inputs before the adapter installs the boot context. No guest execution or
    /// context publication occurs here. The adapter invokes this once per reset, with the current
    /// provisioning and protected binding snapshot, before enabling delivery or fetching code.
    pub fn check_boot<'a>(
        &mut self,
        address: u64,
        provision: &BootProvision,
        read: impl FnMut(u64, &mut [u8]) -> bool,
        info: &'a [u8],
        bases: (u64, u64),
        backing: impl FnMut(Range<u64>) -> Option<u64>,
    ) -> Result<(BootEntry, BootHeader<'a>), BootError> {
        if self.stop().is_some() {
            return Err(BootError::State);
        }
        let result = (|| {
            let entry = validate_descriptor(address, provision, read)?;
            let placement = BootPlacement {
                controller_base: bases.0,
                timer_base: bases.1,
                timer_source: self.timer_source(),
                max_source_id: self.max_source_id(),
            };
            let header = validate_header(info, entry.header_offset, placement, backing)?;
            if header
                .backing
                .iter()
                .any(|r| overlaps(r, &provision.operand) || overlaps(r, &provision.call))
            {
                return Err(BootError::State);
            }
            Ok((entry, header))
        })();
        if let Err(error) = result {
            self.fatal(error as u8);
        }
        result
    }
}
