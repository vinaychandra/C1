//! Native system-instruction help for context control, protected requests, and devices.
//! Checked management requests share refusal conventions, while transfers and
//! event reads keep their distinct continuation and status behavior.

use super::{Help, help};

/// Describe a recognized system mnemonic, validating named event fields and adding request status rules.
pub(super) fn explain(name: &str, operand: &str) -> Option<Help> {
    let (summary, stack, note) = match name {
        "wait" => (
            "Wait for work without changing the stack.",
            "[…] → […]",
            "An authorized idle hint, not an atomic memory wait or a general blocking call.",
        ),
        "ie.exchange" => (
            "Replace this core's interrupt-enable state and return its old value.",
            "[…, requested] → […, old]",
            "Changes the local core only; it does not end an active interrupt episode.",
        ),
        "context.switch" => (
            "Suspend this caller and activate an eligible target context.",
            "[…, target_ref] → […, status]",
            "Caller receives 0 on successful resumption, 1 on refusal, or 2 for an authorized terminated target. A reference is not a saved-state pointer.",
        ),
        "cpu.info" => (
            "Query a CPU capability or ISA property.",
            "[…, selector:i32] → […, value:i64]",
            "Unknown query numbers return zero; feature bits must be checked before using optional instructions.",
        ),
        "yield" => (
            "Hand control to the designated scheduler.",
            "[…] → […, status]",
            "Returns 1 on refusal, or 0 when eventually resumed after a successful handoff.",
        ),
        "exit" => (
            "End the current ordinary worker.",
            "[…] → no continuation",
            "This retires a worker; it does not retire the entire protection domain.",
        ),
        "irq.return" => (
            "Return to the exact interrupted suspension.",
            "[…] → […, status]",
            "Restricted to the current IRQ episode; refusal gives 1, success gives 0 on the next IRQ activation.",
        ),
        "irq.schedule" => (
            "End the IRQ episode by handing off to its designated scheduler.",
            "[…] → […, status]",
            "Cannot choose an arbitrary worker. Refusal gives 1; successful handoff returns 0 on the next IRQ.",
        ),
        "irq.retry" => (
            "Resume the original IRQ continuation after approved recovery.",
            "[…] → […, status]",
            "Does not end the active IRQ episode. The recovery context receives 0 on next activation after success, or 1 on refusal.",
        ),
        "domain.create" => (
            "Create a fresh, non-running protection domain.",
            "[…, launch] → […, domain, status]",
            "The approved immutable launch proposal constrains entry; this cannot select an arbitrary PC.",
        ),
        "auth.grant" => (
            "Grant a scoped power to a domain before its first activation.",
            "[…, domain, power, scope] → […, status]",
            "The grantor must already cover the complete requested authority and launch constraints.",
        ),
        "auth.drop" => (
            "Irreversibly give up this domain's power in a scope.",
            "[…, power, scope] → […, status]",
            "Applies to all contexts in the acting domain, including delegation authority.",
        ),
        "domain.retire" => (
            "Terminate a domain's lifetime and withdraw its owned resources.",
            "[…, domain] → […, status]",
            "Success waits for required withdrawal; this is broader than one worker exiting.",
        ),
        "image.seal" => (
            "Validate and seal an executable image and its operand records.",
            "[…, staging, approval] → […, image, status]",
            "Closes writers and establishes instruction visibility before publishing the image.",
        ),
        "instance.bind" => (
            "Create an instance from an image and compatible resource bindings.",
            "[…, domain, image, bindings] → […, instance, status]",
            "Imports, resources and entry constraints are checked before publication.",
        ),
        "bind.replace" => (
            "Replace a mutable call binding if its current version matches.",
            "[…, binding, expected, replacement] → […, status]",
            "Old live versions remain valid for their users; only the owner-authorized binding can change.",
        ),
        "object.retire" => (
            "Retire an unused protected object.",
            "[…, object] → […, status]",
            "Refuses while live uses survive; it cannot destroy a live ordinary memory.",
        ),
        "context.create" => (
            "Create a suspended context at an approved entry.",
            "[…, domain, entry, arguments, stacks, approval] → […, context, status]",
            "Checks typed arguments and both resident stacks; one-shot approval is consumed only on success.",
        ),
        "context.release" => (
            "Release a terminated context's retired identity.",
            "[…, context] → […, status]",
            "A running or merely suspended worker cannot be released.",
        ),
        "stack.extend" => (
            "Install more backing for the stacks of an accepted overflow event.",
            "[…, event, stacks] → […, status]",
            "Preserves live frames and limits; extending backing does not itself authorize retry.",
        ),
        "route.bind" => (
            "Install an authorized scheduler, fault, IRQ or idle route.",
            "[…, kind, subject, target] → […, status]",
            "Route kinds 0–4 select the constrained role; binding a route does not grant general dispatch rights.",
        ),
        "memory.publish" => (
            "Publish an appended, zeroed suffix of ordinary memory.",
            "[…, memory, old_count, new_count, backing] → […, status]",
            "Compares the old count and forbids shrinking; backing must already be checked and usable.",
        ),
        "table.back" => (
            "Install more table backing without changing its visible size.",
            "[…, table, old_capacity, backing] → […, status]",
            "Compares capacity and preserves existing entries; SIZE is published separately.",
        ),
        "page.surrender" => (
            "Withdraw one backed page with its owner's consent.",
            "[…, memory, page] → […, status]",
            "Requires an opted-in ordinary memory and no live covering grant; discarded data is not saved.",
        ),
        "page.reacquire" => (
            "Restore a surrendered page using fresh zeroed backing.",
            "[…, memory, page, backing] → […, status]",
            "Does not grow the memory or restore the page's discarded contents.",
        ),
        "map.publish" => (
            "Publish a content-preserving mapping version change.",
            "[…, memory, expected, backing] → […, status]",
            "Checks the expected version and preserves identity, rights, size and visible contents.",
        ),
        "grant.issue" => (
            "Grant a recipient access to a nonempty range of whole pages.",
            "[…, memory, first, count, recipient, rights] → […, grant, status]",
            "Owner-only issuance; rights use read=1 and write=2. Page coordinates are not byte offsets.",
        ),
        "grant.delegate" => (
            "Delegate a subset of a live grant without widening rights.",
            "[…, grant, first, count, recipient, rights] → […, derived, status]",
            "Uses original-object page coordinates and preserves the original revocation identity.",
        ),
        "window.map" => (
            "Map granted pages into available recipient window slots.",
            "[…, window, slot, grant, first, count, rights] → […, status]",
            "Checks a nonempty subrange and rights; mapping does not transfer ownership.",
        ),
        "window.release" => (
            "Release one window slot matching the expected grant lifetime.",
            "[…, window, slot, expected] → […, status]",
            "A revoked slot can still match its retained identity; this does not revoke peers' mappings.",
        ),
        "grant.revoke" => (
            "Revoke an original grant and all derived uses.",
            "[…, grant] → […, status]",
            "Only the owner revokes the original; success includes wait invalidation and outstanding access disposition.",
        ),
        "fault.accept" => (
            "Accept a worker's pending fault in an idle recovery handler.",
            "[…, context] → […, status]",
            "Exactly once per fault; refuses while busy. Direct first delivery already counts as acceptance.",
        ),
        "fault.resolve" => (
            "Retire a faulted worker or approve a checked retry.",
            "[…, event, mode] → […, status]",
            "Mode 0 retires, 1 approves retry. Only the accepting handler may resolve; success consumes the event but does not switch.",
        ),
        "device.assign" => (
            "Assign an isolated, cleaned device register bank to a domain.",
            "[…, bank, domain, approval] → […, assignment, status]",
            "Assignment is exclusive and does not imply DMA rights.",
        ),
        "device.withdraw" => (
            "Close an assignment's device access and resolve outstanding uses.",
            "[…, assignment] → […, status]",
            "The bank stays unavailable for reassignment until cleanup is proven.",
        ),
        "event.read" => {
            let summary = match operand {
                "cause" => "Read the current event's cause code.",
                "info_0" => "Read the current event's first diagnostic value.",
                "info_1" => "Read the current event's second diagnostic value.",
                "occurrence" => "Read the accepted synchronous fault occurrence reference.",
                "worker" => "Read the original faulted worker reference.",
                "instance" => "Read the opaque faulting instance for a linear-memory fault.",
                _ => return None,
            };
            (
                summary,
                "[…] → […, value, status]",
                "Non-consuming handler read. Missing or disallowed fields give zero and status 1; valid zero data gives status 0.",
            )
        }
        "device.read8" | "device.read16" | "device.read32" | "device.read64" => (
            "Read a checked device register at the named bit width.",
            "[…, assignment, byte_offset] → […, value, status]",
            "Offset is bank-relative, not a physical address. Reads zero-extend; stale assignments are denied without bus access.",
        ),
        "device.write8" | "device.write16" | "device.write32" | "device.write64" => (
            "Write the low bits to a checked device register at the named width.",
            "[…, assignment, byte_offset, value] → […, status]",
            "Checks assignment, direction, extent, width and alignment before issuing the write; an access fault is not a refusal status.",
        ),
        _ => return None,
    };
    let mut result = help(summary, stack, note);
    if matches!(
        name,
        "domain.create"
            | "auth.grant"
            | "auth.drop"
            | "domain.retire"
            | "image.seal"
            | "instance.bind"
            | "bind.replace"
            | "object.retire"
            | "context.create"
            | "context.release"
            | "stack.extend"
            | "route.bind"
            | "memory.publish"
            | "table.back"
            | "page.surrender"
            | "page.reacquire"
            | "map.publish"
            | "grant.issue"
            | "grant.delegate"
            | "window.map"
            | "window.release"
            | "grant.revoke"
            | "fault.accept"
            | "fault.resolve"
            | "device.assign"
            | "device.withdraw"
    ) {
        result.note.push_str(" Status 0 = success, 1 = refusal; refusal zeroes other outputs and publishes no change.");
    }
    Some(result)
}
