//! Beginner reference for the text emitted by the Wasm and C1 renderers.
//! [`explain`] selects numeric, memory, shared, or engine-specific explanations
//! and annotates extended operands. The resulting [`Help`] values are deduplicated
//! by the program listing rather than repeated for every instruction row.
mod memory;
mod numeric;
mod system;

/// One instruction's meaning, operand-stack effect, and important execution caveats.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct Help {
    /// Short action-oriented explanation shown beside the instruction.
    pub summary: String,
    /// Before/after operand-stack description, explicitly ordered bottom to top.
    pub stack: String,
    /// Operand interpretation, fault behavior, or other details that prevent common mistakes.
    pub note: String,
}

/// Build a help entry with a consistent bottom-to-top stack orientation label.
fn help(summary: impl Into<String>, stack: impl Into<String>, note: impl Into<String>) -> Help {
    Help {
        summary: summary.into(),
        stack: format!("Bottom → top: {}", stack.into()),
        note: note.into(),
    }
}

/// Explain a rendered instruction. Unknown mnemonics and illegal words have no help.
/// Operands are renderer output, not independently validated assembly input.
pub fn explain(native: bool, text: &str) -> Option<Help> {
    let mut words = text.split_whitespace();
    let raw = words.next()?;
    let operands = text.trim().strip_prefix(raw)?.trim();
    let extended = native
        && (raw.ends_with(".x")
            || matches!(raw, "call" | "tail_check" | "tail_call.placed")
                && operands.starts_with("local.x"));
    let name = if extended {
        raw.strip_suffix(".x").unwrap_or(raw)
    } else {
        raw
    };
    if extended && !extended_name(name) {
        return None;
    }
    let mut result = if name == "atomic" && extended && text.contains("; missing record") {
        help(
            "Access atomic memory using an out-of-line variant record.",
            "Depends on the unavailable load, store or read-modify-write variant",
            "The missing record contains the operation, memory index and byte offset; its exact stack effect cannot be decoded.",
        )
    } else {
        numeric::explain(name)
            .or_else(|| memory::explain(name, native))
            .or_else(|| common(name, operands, native))
            .or_else(|| {
                if native {
                    native_help(name, operands).or_else(|| system::explain(name, operands))
                } else {
                    wasm_help(name)
                }
            })?
    };
    if extended {
        result.note.push_str(" The .x form reads its large immediate operands from an out-of-line record; it does not pop them from the stack.");
        if text.contains("; missing record") {
            result
                .note
                .push_str(" The displayed record is missing, so the operands are unavailable.");
        }
    }
    Some(result)
}

/// Accept extended-record forms only for recognized memory operations and explicit native forms.
fn extended_name(name: &str) -> bool {
    memory::known(name)
        || matches!(
            name,
            "const"
                | "drop"
                | "jmp"
                | "stack.move"
                | "return.placed"
                | "call"
                | "tail_check"
                | "tail_call.placed"
                | "local.get"
                | "local.set"
                | "local.tee"
                | "binding.get"
                | "global.get.direct"
                | "global.set.direct"
                | "global.get.indirect"
                | "global.set.indirect"
                | "table.get"
                | "table.set"
                | "table.size"
                | "memory.size"
                | "table.store.cap"
                | "table.set.size"
                | "memory.fill"
                | "memory.copy"
                | "memory.init"
                | "atomic"
        )
}

/// Explain shared mnemonics while preserving Wasm/native differences in operands and faults.
fn common(name: &str, operands: &str, native: bool) -> Option<Help> {
    let (summary, stack, note) = match name {
        "nop" => (
            "Do nothing and continue to the next instruction.",
            "[…] → […]",
            "Useful as a placeholder; it neither pushes nor consumes a value.",
        ),
        "drop" => {
            return Some(if native {
                help(
                    format!(
                        "Discard the top {} stack slots.",
                        if operands.contains("missing record") {
                            "record-specified"
                        } else {
                            operands
                        }
                    ),
                    "[…, discarded slots…] → […]",
                    "Only lowers the stack pointer; surviving values do not move.",
                )
            } else {
                help(
                    "Discard the top value.",
                    "[…, value] → […]",
                    "Use this when an expression's result is not needed.",
                )
            });
        }
        "select" | "typed_select" if name == "select" || !native => (
            "Choose the first value when the condition is nonzero, otherwise the second.",
            "[…, first, second, condition:i32] → […, selected]",
            "Both candidate values are evaluated before selection; this is not short-circuit control flow.",
        ),
        "i32.const" | "i64.const" => (
            "Push the immediate integer value.",
            "[…] → […, value]",
            "The number in the instruction is an immediate, not a value popped from the stack.",
        ),
        "f32.const" | "f64.const" if !native => (
            "Push the immediate floating-point value.",
            "[…] → […, value]",
            "NaN payload and signed-zero bits are preserved by translation.",
        ),
        "local.get" => (
            "Copy a local variable onto the operand stack.",
            "[…] → […, local value]",
            "The immediate is a local index, not a stack depth. Reading does not remove the local.",
        ),
        "local.set" => (
            "Pop a value and assign it to a local variable.",
            "[…, value] → […]",
            "Unlike local.tee, this consumes the value.",
        ),
        "local.tee" => (
            "Assign the top value to a local and keep it on the stack.",
            "[…, value] → […, value]",
            "Combines local.set with local.get, useful for saving an intermediate result.",
        ),
        "table.get" => (
            "Read a reference from a table element.",
            "[…, element_index] → […, reference]",
            "The immediate selects the table; an out-of-bounds element index traps.",
        ),
        "table.set" => (
            "Store a reference into a table element.",
            "[…, element_index, reference] → […]",
            "The index is below the reference. This does not grow the table; out-of-bounds access traps.",
        ),
        "table.size" => (
            "Push the table's current number of elements.",
            "[…] → […, count]",
            "This is the visible size, not the allocated backing capacity.",
        ),
        "memory.size" => (
            "Push the memory's current size in 64-KiB pages.",
            "[…] → […, pages]",
            "This is a page count, not a byte count; multiply by 65536 for bytes.",
        ),
        "memory.fill" => (
            "Fill a memory range with a repeated byte.",
            "[…, destination, value:i32, length] → […]",
            "Only the low eight bits of value are used; destination and length count bytes.",
        ),
        "memory.copy" => (
            "Copy a byte range between the selected memories.",
            "[…, destination, source, length] → […]",
            "Overlapping ranges in the same memory behave as if copied through a temporary buffer.",
        ),
        "memory.init" => (
            "Copy bytes from a data segment into memory.",
            "[…, destination, segment_offset, length] → […]",
            "The source offset is within the selected data segment, not a memory address.",
        ),
        "atomic.fence" => (
            "Order atomic memory operations without moving stack values.",
            "[…] → […]",
            "A sequentially consistent fence; it is not an atomic wait or a lock.",
        ),
        "unreachable" => (
            "Trap immediately if execution reaches this instruction.",
            "[…] → trap (operands retained)",
            "Often marks a path the program assumes cannot occur; it never continues normally.",
        ),
        "return" if !native => (
            "Leave the current function with its declared results.",
            "[…, results…] → caller's stack with results",
            "Discards the function's remaining locals and temporary operands.",
        ),
        _ => return None,
    };
    let mut h = help(summary, stack, note);
    if native && name == "select" {
        h.stack = h.stack.replace("condition:i32", "condition:slot");
        h.note.push_str(" Tests the full 64-bit condition slot.");
    }
    if matches!(name, "memory.fill" | "memory.copy" | "memory.init") {
        h.note.push_str(if native { " Bounds are checked; completion consumes the operands. Physical faults can expose progressive writes, so already completed writes must not be replayed." } else { " An out-of-bounds source or destination range traps." });
    }
    Some(h)
}

/// Explain Wasm-only structure, calls, references, and operations erased or expanded by lowering.
fn wasm_help(name: &str) -> Option<Help> {
    let (summary, stack, note) = match name {
        "block" => (
            "Begin a structured region whose label exits at its end.",
            "[…, block parameters…] → […, block parameters…] at entry",
            "A branch to this label exits the block, carrying its declared results; the marker itself may emit no C1 instruction.",
        ),
        "loop" => (
            "Begin a structured region whose label returns to its start.",
            "[…, loop parameters…] → […, loop parameters…] at entry",
            "A branch to the loop label passes new loop parameters, not loop results. Entering a loop alone does not repeat it.",
        ),
        "if" => (
            "Choose the then arm for a nonzero condition, or the else arm for zero.",
            "[…, block parameters…, condition:i32] → […, block parameters…]",
            "Both arms must agree on the declared result types; the condition is consumed.",
        ),
        "else" => (
            "Separate the then and else arms of an if.",
            "[…, then results…] → merge; else starts with block parameters",
            "Finishing the then arm skips the else arm. This is a structural marker, not a second condition test.",
        ),
        "end" => (
            "Close the current block, loop, if, or function.",
            "[…, declared results…] → enclosing continuation with results",
            "The function's final end returns to its caller; an inner end merges structured control flow.",
        ),
        "br" => (
            "Branch unconditionally to an enclosing label.",
            "[…, label arguments…] → target with label arguments",
            "Depth 0 is the innermost label. Blocks exit; loops restart. Intermediate temporary values are discarded.",
        ),
        "br_if" => (
            "Branch to an enclosing label when the condition is nonzero.",
            "[…, label arguments…, condition:i32] → […, label arguments…] or target",
            "Consumes the condition on both paths; on fallthrough the label arguments stay on the stack.",
        ),
        "br_table" => (
            "Choose a branch label using an unsigned table index.",
            "[…, label arguments…, index:i32] → selected target",
            "Out-of-range indices choose the final default label; every target takes the same label argument types.",
        ),
        "call" => (
            "Call the indexed function with its declared arguments.",
            "[…, arguments…] → […, results…] after return",
            "Arguments are ordered by the callee's signature, with its last argument on top.",
        ),
        "call_indirect" => (
            "Look up the function at the supplied table index and call it.",
            "[…, arguments…, index] → […, results…] after return",
            "The index is on top. An out-of-bounds index, a null entry or a function with the wrong signature traps before the call.",
        ),
        "return_call_indirect" => (
            "Look up a function in a table and replace the current call frame with its frame.",
            "[…, arguments…, index] → callee; its results go directly to the caller",
            "The lookup checks bounds, null and the signature before the transfer. No new return address is needed.",
        ),
        "return_call" => (
            "Tail-call the indexed function instead of returning here.",
            "[…, arguments…] → callee; its results go to this function's caller",
            "Reuses the call frame; this function has no continuation after the tail call.",
        ),
        "global.get" => (
            "Read a global variable onto the stack.",
            "[…] → […, value]",
            "The immediate is a global index; unlike locals, globals belong to the module instance.",
        ),
        "global.set" => (
            "Pop a value and write a mutable global variable.",
            "[…, value] → […]",
            "Wasm validation rejects writes to immutable globals.",
        ),
        "table.grow" => (
            "Request more table entries, each initialized to the supplied reference.",
            "[…, reference, additional_elements] → […, old_size or −1]",
            "Zero reads the current size. This bounded allocator refuses positive growth without changing the table.",
        ),
        "table.fill" => (
            "Write the same reference into a range of table entries.",
            "[…, start, reference, count] → […]",
            "The complete range must fit before the first write. Counts are in elements, not bytes.",
        ),
        "table.copy" => (
            "Copy references from one table range to another.",
            "[…, destination, source, count] → […]",
            "Both ranges must fit. Overlapping ranges in the same table copy the original values.",
        ),
        "memory.grow" => (
            "Request additional 64-KiB pages and return the previous size.",
            "[…, additional_pages] → […, old_pages or −1]",
            "Failure returns all-one bits, not a trap. This translator refuses positive growth; a zero request returns the current size.",
        ),
        "ref.null" => (
            "Push a null reference of the stated reference type.",
            "[…] → […, null]",
            "A null reference names no object; it is not a function at index zero.",
        ),
        "ref.func" => (
            "Push a reference to the indexed function.",
            "[…] → […, function reference]",
            "This creates a reference; it does not call the function.",
        ),
        "ref.is_null" => (
            "Test whether a reference is null.",
            "[…, reference] → […, is_null:i32]",
            "Returns 1 for null and 0 for a non-null reference.",
        ),
        "i32.reinterpret_f32"
        | "i64.reinterpret_f64"
        | "f32.reinterpret_i32"
        | "f64.reinterpret_i64" => (
            "Interpret the same bits as the other numeric type.",
            "[…, value] → […, same bits with new type]",
            "No numeric conversion or rounding occurs. C1 uses untagged slots, so the translator erases this operation.",
        ),
        _ => return None,
    };
    Some(help(summary, stack, note))
}

/// Explain an allowed explicit trap cause and the diagnostic slots supplied by its caller.
fn trap(operand: &str) -> Option<Help> {
    let cause = u16::from_str_radix(operand.strip_prefix("0x")?, 16).ok()?;
    let (name, diagnostic) = match cause {
        0x00 => (
            "illegal instruction",
            "Diagnostics normally identify the rejected instruction word and zero.",
        ),
        0x02 => (
            "unreachable code",
            "The standard diagnostics are both zero.",
        ),
        0x03 => (
            "breakpoint",
            "The first diagnostic is a breakpoint ID; the second is zero.",
        ),
        0x10 => (
            "integer division by zero",
            "Arithmetic diagnostics identify the instruction word and zero; no result is produced.",
        ),
        0x11 => (
            "integer overflow",
            "Signed minimum divided by −1 overflows; signed remainder for the same operands does not.",
        ),
        0x12 => (
            "invalid conversion",
            "A trapping float-to-integer conversion rejects NaN and out-of-range results.",
        ),
        0x20 => (
            "memory out of bounds",
            "Diagnostics describe the effective start and packed memory/access information.",
        ),
        0x21 => (
            "memory protection violation",
            "Diagnostics identify the effective start and attempted memory access rights.",
        ),
        0x22 => (
            "page fault",
            "Diagnostics identify the first touched byte in the failing page and packed memory information.",
        ),
        0x23 => (
            "misaligned atomic access",
            "Diagnostics identify the effective address and memory/access width.",
        ),
        0x24 => (
            "revoked memory grant",
            "This cause is not retryable; diagnostics identify the failed access or cancelled wait.",
        ),
        0x30 => (
            "stack overflow",
            "The diagnostics are the exact operand-stack and control-stack deficit in bytes, in that order.",
        ),
        0x31 => (
            "invalid stack bounds",
            "Malformed ordinary-return diagnostics are both zero.",
        ),
        0x40 => (
            "table out of bounds",
            "Diagnostics are the attempted element index and local table index.",
        ),
        0x41 => (
            "null reference",
            "For table uses, diagnostics are the attempted element and table index; otherwise both are zero.",
        ),
        0x42 => (
            "indirect-call type mismatch",
            "Diagnostics expose element and table indices, not raw references or signature data.",
        ),
        _ => return None,
    };
    Some(help(
        format!("Raise a synchronous {name} fault."),
        "[…, info_0, info_1] → fault (operands retained)",
        format!(
            "{diagnostic} TRAP reads but does not pop these two supplied diagnostic slots; it cannot synthesize a physical fault or interrupt authority."
        ),
    ))
}

/// Explain native control flow, frame layout, bindings, and other non-system C1 operations.
fn native_help(name: &str, operands: &str) -> Option<Help> {
    let (summary, stack, note) = match name {
        "const" => (
            "Push raw 64-bit slot bits from the constant record.",
            "[…] → […, raw bits]",
            "The same slot bits may represent an integer, float or reference according to the validated program.",
        ),
        "jmp" => (
            "Jump to the displayed native byte address.",
            "[…] → […]",
            "The encoded displacement counts instructions from this instruction, but the disassembler shows the resolved byte target.",
        ),
        "jz" => (
            "Jump to the displayed address if the condition is zero.",
            "[…, condition:slot] → […] on both paths",
            "Tests the full 64-bit slot and consumes it even when the branch is not taken.",
        ),
        "jnz" => (
            "Jump to the displayed address if the condition is nonzero.",
            "[…, condition:slot] → […] on both paths",
            "Tests the full 64-bit slot and consumes it even on fallthrough.",
        ),
        "return" => {
            return Some(help(
                format!("Return to the caller with {} result slot(s).", operands),
                "[frame…, optional result] → caller with result(s)",
                "The inline count is 0 or 1. A single result is moved to the callee's frame base; a root return ends its activation.",
            ));
        }
        "return.placed" => (
            "Return with results already placed at the frame base.",
            "[results at FP, remaining frame…] → caller with results",
            "The immediate is the result count. Unlike ordinary return, this does not move the top value into position.",
        ),
        "call" if operands.starts_with("local ") || operands.starts_with("local.x ") => (
            "Call the local function descriptor with in-place arguments.",
            "[…, arguments…] → […, results…] after return",
            "Keeps the current instance context; the immediate indexes a protected function descriptor, not a byte PC.",
        ),
        "call" if operands == "stack" => (
            "Call the protected function and instance pair on the stack.",
            "[…, arguments…, descriptor, MCP] → […, results…] after return",
            "Consumes the exact protected target pair above the arguments; it is not an arbitrary raw-address call.",
        ),
        "tail_check"
            if operands.starts_with("local ")
                || operands.starts_with("local.x ")
                || operands == "stack" =>
        {
            (
                "Check the tail-call target and capacity before rearranging arguments.",
                "[…, arguments… (, descriptor, MCP)] → unchanged",
                "Checks at the current frame base without consuming the stack target pair. Stack forms carry the pair; local forms use an immediate descriptor.",
            )
        }
        "tail_call.placed"
            if operands.starts_with("local ")
                || operands.starts_with("local.x ")
                || operands == "stack" =>
        {
            (
                "Enter the checked tail-call target with arguments already at the frame base.",
                "[arguments at FP, optional target pair] → callee in reused frame",
                "Reuses the caller's control frame. Stack forms consume the protected descriptor/MCP pair; there is no return here.",
            )
        }
        "binding.get" => (
            "Push a call binding's protected function and instance pair.",
            "[…] → […, descriptor, MCP]",
            "The instance context MCP is on top; CALL STACK consumes the pair above its arguments.",
        ),
        "global.get.direct" => (
            "Read a global at a static offset in this instance.",
            "[…] → […, value]",
            "width is bytes: 4 clears the high 32 slot bits; 8 preserves all bits. offset is a byte offset, not a global index.",
        ),
        "global.set.direct" => (
            "Write a global at a static offset in this instance.",
            "[…, value] → […]",
            "Writes the low 4 or 8 bytes selected by width; mutability was proved during admission.",
        ),
        "global.get.indirect" => (
            "Read a global through an imported binding cell.",
            "[…] → […, value]",
            "The static offset locates the binding cell; width chooses 4 or 8 value bytes, not pointer size.",
        ),
        "global.set.indirect" => (
            "Write a global through an imported binding cell.",
            "[…, value] → […]",
            "The static offset locates the binding cell; admission must prove the imported global is writable.",
        ),
        "stack.move" => (
            "Copy a bounded range of stack slots within the current frame.",
            "[frame slots…] → [frame slots with destination overwritten…]",
            "Operands are destination depth, source depth, count. Depth 1 is the top; copy behaves through a temporary and preserves stack/frame/control pointers.",
        ),
        "locals.zero" => (
            "Append the stated number of zero-initialized local slots.",
            "[…] → […, zero slots…]",
            "The displayed count is 1–32; the encoded field stores count minus one.",
        ),
        "locals.reserve" => (
            "Reserve additional local slots without initializing them.",
            "[…] → […, uninitialized slots…]",
            "Admission must prove these slots cannot be observed before initialization; this is not equivalent to pushing zero.",
        ),
        "table.store.cap" => (
            "Store a reference within a table's backing capacity.",
            "[…, index, reference] → […]",
            "Restricted growth helper: it does not change capacity or publish a new visible SIZE.",
        ),
        "table.set.size" => (
            "Publish a checked new table size.",
            "[…, new_count] → […]",
            "Does not allocate backing; checked release publication makes initialized entries visible.",
        ),
        "breakpoint" => (
            "Raise a synchronous breakpoint fault with the immediate ID.",
            "[…] → fault (operands retained)",
            "The breakpoint ID is diagnostic; no operand is popped.",
        ),
        "trap" => return trap(operands),
        _ => return None,
    };
    Some(help(summary, stack, note))
}
