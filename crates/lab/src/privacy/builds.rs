//! Exercise the protected linker and the owner-only inspection policy on real launches.

use anyhow::{Error, Result, bail, ensure};
use c1_isa::{Signature, Ty};
use c1_platform::admission::{owner::*, *};

/// Host setup pins the exact portable input, build authority and recipient.
fn packaged(root: &Admission, wat: &str, params: Vec<Ty>) -> Result<(Artifact, Requirement)> {
    let package = wat::parse_str(wat)?;
    let provider = root.provider();
    let artifact = root.translate(&package, &provider).map_err(Error::msg)?;
    Ok((
        artifact,
        Requirement {
            package,
            producer: root.producer(),
            provider,
            export: "run".into(),
            signature: Signature {
                params,
                results: vec![Ty::I32],
            },
        },
    ))
}

/// Stop after the native CALL but before the callee executes its first word.
fn enter(execution: &mut Execution<'_>) -> Result<()> {
    for _ in 0..64 {
        execution.step().map_err(Error::msg)?;
        if execution.depth() == 1 {
            return Ok(());
        }
    }
    bail!("expected an outstanding call")
}

/// Read only a completed single-result invocation, never the live operand stack.
fn finish(execution: &mut Execution<'_>) -> Result<u32> {
    for _ in 0..64 {
        execution.step().map_err(Error::msg)?;
        if let Some(&[result]) = execution.result() {
            return Ok(result.try_into()?);
        }
    }
    bail!("expected one program result")
}

/// Even byte-for-byte identical code from a different provider must be refused.
/// Check both the call in progress and the next resolution of the binding.
pub(super) fn provider() -> Result<u32> {
    let root = Admission::new();
    let (caller, requirements) = packaged(
        &root,
        r#"(module (func (result i32) unreachable)
            (func (export "run") (result i32) call 0 i32.const 1 i32.add))"#,
        vec![],
    )?;
    let source = r#"(module (func (export "run") (result i32) i32.const 41))"#;
    let (right, pin) = packaged(&root, source, vec![])?;
    let (wrong, other) = packaged(&root, source, vec![])?;
    let mut binding = root
        .bind_linked(&caller, &requirements, &right, &pin)
        .map_err(Error::msg)?;
    let launch = binding.resolve().map_err(Error::msg)?;
    let mut pending = launch.start().map_err(Error::msg)?;
    enter(&mut pending)?;
    ensure!(root.replace_linked(&mut binding, &wrong, &pin).is_err());
    // A valid proposal for another provider still cannot replace this binding.
    ensure!(root.replace_linked(&mut binding, &wrong, &other).is_err());
    ensure!(binding.version() == 1 && pending.depth() == 1);
    let answer = finish(&mut pending)?;
    let next = binding.resolve().map_err(Error::msg)?;
    ensure!(answer == 42 && finish(&mut next.start().map_err(Error::msg)?)? == answer);
    Ok(answer)
}

/// A bounded instrumentation pass for one template. Both builds check for a
/// fresh page, then check that their own word survived the nested call.
fn app(root: &Admission, contract: Contract) -> Result<(Artifact, Requirement)> {
    let report = match contract {
        Contract::Private => "i32.const 0",
        Contract::Inspectable => "i32.const 0 i32.load",
    };
    let source = format!(
        r#"(module (memory 1)
        (func $report (result i32) {report})
        (func (export "run") (param i32) (result i32)
            i32.const 0 i32.load if unreachable end
            i32.const 0 local.get 0 i32.store
            call $report
            i32.const 0 i32.load local.get 0 i32.ne if unreachable end))"#
    );
    packaged(root, &source, vec![Ty::I32])
}

/// Leave the factory build paused with live data while the owner decides.
/// The submitted number is an input to a new execution, not a debugger read.
pub(super) fn owner(inspect: bool, sample: u32) -> Result<Option<u32>> {
    let factory = Admission::new();
    let local = Admission::new();
    let (original, default) = app(&factory, Contract::Private)?;
    let (mut policy, key) = DevicePolicy::provision(default);
    let args = &[0x71ac_35ef];
    let first = policy
        .launch(Contract::Private, &factory, &original, args)
        .map_err(Error::msg)?;
    let mut paused = first.start().map_err(Error::msg)?;
    enter(&mut paused)?;

    let (candidate, proposal) = app(&local, Contract::Inspectable)?;
    let input = &[u64::from(sample)];
    // A kernel can deliver the same package and even mint its own unrelated root.
    // Neither gives it the key returned at this device's provisioning boundary.
    let (_, foreign) = DevicePolicy::provision(app(&local, Contract::Private)?.1);
    ensure!(
        policy
            .approve_inspection(&foreign, proposal.clone())
            .is_err()
    );
    ensure!(
        policy
            .launch(Contract::Inspectable, &local, &candidate, input)
            .is_err()
    );
    let result = if inspect {
        policy
            .approve_inspection(&key, proposal)
            .map_err(Error::msg)?;
        let copy = policy
            .launch(Contract::Inspectable, &local, &candidate, input)
            .map_err(Error::msg)?;
        ensure!(copy.identity() != first.identity());
        let observed = finish(&mut copy.start().map_err(Error::msg)?)?;
        ensure!(observed == sample);
        Some(observed)
    } else {
        None
    };
    ensure!(
        policy
            .launch(Contract::Private, &local, &candidate, input)
            .is_err()
    );
    let future = policy
        .launch(Contract::Private, &factory, &original, args)
        .map_err(Error::msg)?;
    ensure!(first.identity() == future.identity() && paused.depth() == 1);
    ensure!(finish(&mut paused)? == 0 && finish(&mut future.start().map_err(Error::msg)?)? == 0);
    Ok(result)
}

#[cfg(test)]
mod tests {
    //! Admission checks must hold through the next native return.
    use super::*;

    /// Identical interfaces cannot redirect a call that is already on the stack.
    #[test]
    fn substitute_cannot_take_an_outstanding_return() {
        assert_eq!(provider().unwrap(), 42);
    }

    /// Both starts see zeroed RAM. Only the second program reports the word it stored.
    #[test]
    fn copy_can_report_zero_without_reading_the_original() {
        assert_eq!(owner(false, 123).unwrap(), None);
        assert_eq!(owner(true, 0).unwrap(), Some(0));
        assert_eq!(owner(true, 123).unwrap(), Some(123));
    }
}
