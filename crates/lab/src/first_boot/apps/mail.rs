//! One explicit, opt-in shared page. A owns both its pages. B's two-slot
//! window maps B's private first page and A's second page, never A's stack.
use super::*;
use c1_platform::ownership::{self, AddressWidth::I32, BindingId, Rights, Width};

/// Read-only development observations. Guests never consume these copies.
pub(in crate::first_boot) struct Mailbox {
    bindings: [(ownership::DomainId, BindingId); 2],
    pub(in crate::first_boot) shared: [u8; 32],
    pub(in crate::first_boot) private: [[u8; 64]; 2],
}

/// Allocate before boot, grant once and leave revocation to guest domain retirement.
pub(in crate::first_boot) fn pair<'a>(
    m: &mut Machine<'a>,
    a: DomainId,
    b: DomainId,
    first: &'a Code,
    w: &'a Workspace,
) -> Result<([ContextId; 2], Mailbox)> {
    let owner = m.memory_domain(a).map_err(anyhow::Error::msg)?;
    let peer = m.memory_domain(b).map_err(anyhow::Error::msg)?;
    let o = m.ownership_mut();
    let fail = |_| anyhow!("Could not provision the shared page");
    let pages = o.create_memory(owner, I32, 2, 2, false).map_err(fail)?;
    let local = o.create_memory(peer, I32, 1, 1, false).map_err(fail)?;
    let window = o.create_window(peer, I32, 2).map_err(fail)?;
    for (index, actor, memory) in [(0, peer, local), (1, owner, pages)] {
        let grant = o
            .issue(actor, memory, index, 1, peer, Rights::RW)
            .map_err(fail)?;
        o.map_window(peer, window, index, grant, index, 1, Rights::RW)
            .map_err(fail)?;
    }
    let bindings = [
        (
            owner,
            o.bind_memory(owner, pages, Rights::RW).map_err(fail)?,
        ),
        (peer, o.bind_window(peer, window, Rights::RW).map_err(fail)?),
    ];
    let features = w.profile.features();
    let mut admit = |index: usize, domain, code: &'a Code| {
        let token = index as u64 + 1;
        m.provision_mapped(
            domain,
            ContextSpec::worker(token, token, token, features),
            &code.image,
            "run",
            w.args(index),
            Config {
                features,
                ..board_config()
            },
            &[bindings[index].1],
        )
        .map_err(anyhow::Error::msg)
    };
    let workers = [admit(0, a, first)?, admit(1, b, &w.second)?];
    Ok((
        workers,
        Mailbox {
            bindings,
            shared: [0; 32],
            private: [[0; 64]; 2],
        },
    ))
}

impl Mailbox {
    /// Observe committed writes, including bulk chunks. A slot can change many times
    /// before a context switch. Retain the final sample after teardown for playback.
    pub(in crate::first_boot) fn observe(
        &mut self,
        m: &mut Machine<'_>,
        slot: usize,
    ) -> Result<Option<String>> {
        let (actor, binding) = self.bindings[slot];
        let o = m.ownership_mut();
        let read = |start: u64, out: &mut [u8]| -> Result<()> {
            for (i, chunk) in out.chunks_exact_mut(8).enumerate() {
                let word = o
                    .load(actor, binding, start + (i as u64) * 8, 0, Width::B8, false)
                    .map_err(|_| anyhow!("Missing board memory"))?;
                chunk.copy_from_slice(&word.to_le_bytes());
            }
            Ok(())
        };
        read(0, &mut self.private[slot])?;
        let before = self.shared;
        read(65536, &mut self.shared)?;
        Ok(self
            .shared
            .iter()
            .zip(before)
            .position(|(a, b)| *a != b)
            .map(|i| {
                let start = i / 4 * 4;
                let mut bytes = [0; 4];
                bytes.copy_from_slice(&self.shared[start..start + 4]);
                format!(
                    "App {} changed shared word at {:#x} to {}",
                    ["A", "B"][slot],
                    65536 + start,
                    u32::from_le_bytes(bytes)
                )
            }))
    }
}
