//! Run independent C1 privacy checks. Only explicit, public observations enter the trace.

mod builds;
mod revoked;
mod scheduler;

use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

/// The host plays the owner in a disposable simulation, not on the user's device.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Decision {
    Keep,
    Inspect,
}

/// Untrusted demo input. No request names an existing session, image or owner key.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Options {
    pub decision: Decision,
    pub sample: u32,
}

/// Record only completed checks. The browser can revisit them without running
/// more guest code or replaying an authority change against an existing device.
pub(super) fn record(options: Options) -> Result<Value> {
    let report = scheduler::run(0x1234_5678, false)?;
    ensure!(
        report == scheduler::run(0x8012_3456, true)?,
        "scheduler reports differ"
    );
    ensure!(
        report.fields == scheduler::live_fault(0x8012_3456)?,
        "live event disclosed"
    );
    let answer = builds::provider()?;
    let cause = revoked::probe()?;
    let diagnostic = builds::owner(
        matches!(options.decision, Decision::Inspect),
        options.sample,
    )?;
    let choice = if diagnostic.is_some() {
        json!({
            "key":"owner", "actor":"Device owner", "outcome":"allowed",
            "title":"Launch an inspectable copy",
            "detail":"The owner approves a local build that reports one word of its own memory. The manufacturer supplies a default, not a veto.",
            "operation":"Approve local build → start new app",
            "observation":"The copy returned its own demo number.",
            "evidence":"The copy checked for a zeroed page before writing the number. Its package and privacy contract differ from the original."
        })
    } else {
        json!({
            "key":"owner", "actor":"Device owner", "outcome":"observed",
            "title":"Keep the original private",
            "detail":"The local build is available, but the owner hasn’t authorized it. Try the other choice below.",
            "operation":"Keep factory policy",
            "observation":"No diagnostic. The copy did not run.",
            "evidence":"The original still has a live call. No inspection approval was installed."
        })
    };
    Ok(json!({"diagnostic":diagnostic, "events":[
        {
            "key":"suspend", "actor":"Scheduler", "outcome":"allowed",
            "title":"An app gives up the CPU",
            "detail":"The scheduler can run this app. Inside a function, the app yields while it still has work to do.",
            "operation":"SWITCH → YIELD",
            "observation":format!("Success (0). The scheduler still has context handle {}.", report.handle),
            "evidence":"The app has a live local and a pending return. Neither was passed to the scheduler."
        },
        {
            "key":"stack", "actor":"Scheduler", "outcome":"denied",
            "title":"Can the scheduler read the app’s stack?",
            "detail":"Both programs have a local numbered zero. The scheduler tries to read the app’s local while the app is paused.",
            "operation":"LOCAL.GET 0",
            "observation":format!("It read its own slot: context handle {}. That handle is not a pointer to the app’s stack.", report.handle),
            "evidence":"The read succeeded locally. Changing the app’s private value made no difference to what the scheduler read."
        },
        {
            "key":"redirect", "actor":"Scheduler", "outcome":"denied",
            "title":"Can it force a different return?",
            "detail":"The scheduler tries to use the app’s handle to retry a fault. Then it tries returning from an interrupt it never handled.",
            "operation":"FAULT.RESOLVE → IRQ.RETURN",
            "observation":format!("Both returned UNAVAILABLE ({}). The scheduler kept the CPU.",report.redirect),
            "evidence":"A context handle is neither an accepted fault nor an interrupt. Neither request changed the saved return."
        },
        {
            "key":"resume", "actor":"Scheduler", "outcome":"allowed",
            "title":"Resume at the saved instruction",
            "detail":"An ordinary switch selects the app, not an address inside it.",
            "operation":"SWITCH → app returns",
            "observation":"Success (0). The app’s return value was not delivered to the scheduler.",
            "evidence":"The saved instruction, frame pointer, operand stack and return frames matched on resume. The caller used the result."
        },
        {
            "key":"fault", "actor":"Scheduler", "outcome":"denied",
            "title":"What if the app crashes?",
            "detail":"Compare a normal exit with a second run that reads outside memory. The scheduler tries to claim the fault and read its details.",
            "operation":"SWITCH → FAULT.ACCEPT → EVENT.READ",
            "observation":format!("Both runs: TERMINATED ({}). No fault to claim. All {} fields returned zero with status 1.",report.terminal,report.fields.len()),
            "evidence":"Even with a live report, only the app’s handler read the fault address, before and after yielding to the scheduler. Timing is not hidden."
        },
        {
            "key":"provider", "actor":"Kernel", "outcome":"denied",
            "title":"Swap the provider mid-call",
            "detail":"A new provider offers identical code and the same signature. The app approved a particular recipient, not just a function type.",
            "operation":"Replace linked provider",
            "observation":"The replacement was refused. The original binding stayed in place.",
            "evidence":format!("The pending call and the next call both returned {answer}. The binding stayed at version 1.")
        },
        {
            "key":"revoke", "actor":"Scheduler", "outcome":"denied",
            "title":"Read the same page after revocation",
            "detail":"The scheduler reads a shared page. The app withdraws access, then yields. The scheduler tries the same address again.",
            "operation":"LOAD → GRANT.REVOKE → LOAD",
            "observation":"The first read worked. The second faulted without returning data.",
            "evidence":format!("Fault {cause:#x} at the second load. The app’s page was unchanged. Revocation cannot erase what the scheduler already saw.")
        },
        {
            "key":"translator", "actor":"Kernel", "outcome":"denied",
            "title":"Who can approve a translator?",
            "detail":"A kernel delivers a local build with inspection enabled. It tries to approve that build using a key from another device policy.",
            "operation":"Submit inspection build → request launch",
            "observation":"Approval refused. The delivered build could not start.",
            "evidence":"The build translated successfully. Only the owner key issued for this policy can approve it. The Lab models that key outside the guest."
        },
        choice,
        {
            "key":"original", "actor":"Original app", "outcome":"observed",
            "title":"Return to the original session",
            "detail":"The original was paused inside a call throughout the owner’s decision. It resumes under its original contract.",
            "operation":"Return → verify saved memory",
            "observation":"The app found its own word intact. It exported no memory contents.",
            "evidence":"The inspection build could not launch under the original identity. A fresh private launch also reported no diagnostic."
        }
    ]}))
}
