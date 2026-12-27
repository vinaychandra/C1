# What the simulator tests

[Draft 2 §10](../DRAFT2-ISA.md#10-conformance-and-freeze-criteria) names 35 scenarios.
Each has a test that executes the relevant C1 instructions. Some tests also
use the host to allocate memory, inject a failure or arrange a particular order
of events.

## Run the checks

From the repository root, with Python 3.9+, Cargo and Node.js 22:

```sh
python3 -B checks/conformance.py --run --require-complete
```

The checker matches scenario IDs against the spec, looks up each test in Cargo
and runs it by exact name. Omit `--run` to check the references alone. Exit
code `1` means a scenario lacks coverage; `2` means the checker found a bad
reference, an invalid table or a failing test.

## Read the results

A result marked `Covered` means the test observed the behavior in this simulator.
In Q4, for example, an interrupt stops a worker at byte address 12. While the
handler is active, a second core runs the worker until it yields at address 28.
A scheduler can resume it there. The original handler cannot: its return is
valid only for the stop at address 12.

| IDs | What to look for |
| --- | --- |
| D1–D3 | Which fault wins during decode? Do software helpers and optional instructions agree? |
| S1–S4 | Can a call fail or be interrupted without losing its arguments or return address? |
| I1–I2 | What can another instance see while a global changes or a table grows? |
| M1–M8 | Which bytes changed before a fault? Can a stale mapping reach a reused page? |
| G1–G2 | Who keeps access after revocation? Which waiter gets the notification? |
| C1–C8 | Who can activate a context, accept a fault or retire a resource? |
| Q1–Q6 | When is a source claimed, completed and safe to deliver again? |
| B1–B2 | Which code and bindings survive a reset or provider replacement? |

<details>
<summary>Exact tests and observations for all 35 scenarios</summary>

Each reference is a repository path followed by `#` and the Cargo test name.
The native column covers instruction execution. The host column lists separate
checks of Rust services or fixtures. The checker reads this table directly.

| ID | Native evidence | Host-only evidence | Observation / remaining gap |
|---|---|---|---|
| D1 | `crates/lab/tests/dual_profile.rs#d1_optional_primary_precedes_record_read_and_preserves_inputs` | — | Covered: Without BULK, FILL.X faults before reading its record. With BULK, the bad read faults. Neither changes the PC, operands or RAM. |
| D2 | `crates/lab/tests/dual_profile.rs#d2_producer_emits_zero_padding_and_disassembler_flags_corruption`; `crates/lab/tests/dual_profile.rs#d2_illegal_variant_and_nonrepresentable_p24_target_are_not_record_faults`; `crates/lab/tests/dual_profile.rs#d2_cpu_info_unknown_queries_return_zero_and_retired_trap_is_illegal` | `crates/translate/src/lib.rs#publication::d2_rejects_nonzero_record_padding_before_publication` | Covered: The translator rejects bad padding and short records. The CPU rejects invalid variants and targets. Unknown CPU queries return zero. |
| D3 | `crates/lab/tests/dual_profile.rs#d3_numeric_helpers_and_native_instructions_agree_with_node`; `crates/translate/tests/division.rs#all_integer_division_forms_match_wasm_results_and_traps`; `crates/translate/tests/soft_float.rs#bit_operations_preserve_nan_payloads_and_zero_signs`; `crates/translate/tests/soft_float.rs#min_max_canonicalize_nan_and_choose_signed_zero`; `crates/translate/tests/soft_float.rs#truncations_match_at_integer_boundaries_and_nan` | — | Covered: Node and both C1 profiles agree on the selected divisions, remainders, NaN bits, saturations and signed zeros. Traces distinguish helpers from extension instructions. |
| S1 | `crates/platform/tests/stack_interrupts.rs#s1_outer_and_nested_calls_report_deficits_before_consuming_the_pair`; `crates/cpu/tests/calls.rs#overflow_preserves_state_and_reports_both_deficits`; `crates/translate/tests/indirect.rs#exact_peak_accounts_for_dispatch_scratch_and_rejects_one_slot_less`; `crates/cpu/src/control_tests.rs#control_tests::s1_refused_nested_calls_preserve_each_private_record_and_operand` | — | Covered: Exact fits succeed, including calls with no arguments or more results than arguments. A shortage on either stack preserves registers, operands and return records. |
| S2 | `crates/platform/tests/stack_interrupts.rs#s2_irq_resumes_after_each_overlapping_move_and_reserve_word`; `crates/platform/src/admission/tests.rs#admission::tests::s2_irq_after_each_translated_overlapping_move_preserves_private_state`; `crates/platform/tests/admission.rs#unproved_stack_reads_are_rejected_before_publication_and_locals_are_zeroed` | `crates/translate/src/lib.rs#publication::s2_rejects_unproved_local_read_before_publication` | Covered: Interrupts resume at the next move or reserve. Translated locals start at zero. Reserving uninitialized slots requires proof the translator does not supply. |
| S3 | `crates/platform/tests/stack_interrupts.rs#s3_tail_keeps_checked_pair_after_native_table_mutation_and_each_move`; `crates/platform/tests/stack_interrupts.rs#s3_placed_tail_rejects_a_substituted_pair_even_if_it_names_the_same_function`; `crates/platform/tests/stack_interrupts.rs#s3_final_tail_record_fault_retries_only_repaired_reads` | — | Covered: The checked tail target survives rebinding and interrupts. Repairing a transient read allows one transfer without a new frame. Missing backing prevents retry. |
| S4 | `crates/platform/tests/stack_interrupts.rs#s4_malformed_nested_return_does_not_become_root_exit`; `crates/platform/tests/machine.rs#root_return_retires_instead_of_reexecuting_completed_cpu`; `crates/cpu/src/control_tests.rs#control_tests::s4_missing_control_record_is_not_root_authority` | — | Covered: A missing return record faults before the stack read. Results stay intact. Only a valid root return exits. |
| I1 | `crates/cpu/tests/shared_resources.rs#native_reexport_updates_authoritative_adjacent_cells`; `crates/cpu/tests/shared_resources.rs#stale_global_binding_never_falls_back_after_storage_reuse`; `crates/cpu/tests/shared_resources.rs#native_reexport_after_reuse_preserves_adjacency_and_faults_stale_store` | `crates/cpu/tests/shared_resources.rs#global_reuse_requires_retirement_and_matching_layout`; `crates/cpu/src/resources/shared.rs#resources::shared::tests::retired_globals_reuse_the_same_cleared_allocation` | Covered: A 32-bit global write preserves its neighbor through re-exports. Reusing cleared storage does not revive stale reads or writes. |
| I2 | `crates/cpu/tests/shared_resources.rs#native_growth_requires_backing_and_complete_initialization_before_publish`; `crates/cpu/tests/shared_resources.rs#grower_loss_before_and_after_publish_preserves_only_visible_prefix`; `crates/cpu/tests/shared_resources.rs#concurrent_growers_across_flattened_bindings_have_exactly_one_winner` | — | Covered: Readers see only the published prefix. A contender cannot steal growth rights. Once the host confirms termination, recovery preserves the last published size. |
| M1 | `crates/platform/tests/memory_conformance.rs#m1_split_eight_byte_store_and_atomic_alignment` | — | Covered: An eight-byte store at 0xFFFC changes neither page on denial. The fault reports the first denied byte. Atomic alignment takes precedence over page denial. |
| M2 | `crates/platform/tests/mapped_bulk.rs#native_bulk_empty_ranges_and_source_first_failures`; `crates/cpu/tests/segments.rs#segment_drop_is_per_instance_and_zero_length_is_valid` | — | Covered: Empty ranges may end at the boundary. An identical nonempty copy still checks access. INIT observes each instance’s own segment state. |
| M3 | `crates/platform/tests/memory_conformance.rs#m3_two_windows_reverse_duplicate_and_withdraw_after_progress`; `crates/platform/tests/mapped_bulk.rs#native_copy_stages_before_overlapping_writes` | — | Covered: A reversed two-page copy reads original bytes even through aliases. After revocation, a marker in the completed prefix proves the CPU did not replay it. |
| M4 | `crates/platform/tests/memory_conformance.rs#m4_hostile_remap_and_retirement_cannot_retarget_staged_copy`; `crates/platform/tests/machine_management.rs#backing_plans_cannot_retarget_or_replay_growth_and_remap` | — | Covered: The host cannot reclaim live pages. Retirement withdraws a staged copy, stale access faults and a new owner sees cleared storage. |
| M5 | `crates/platform/tests/machine_management.rs#m5_native_surrender_and_reacquire_are_independent_page_commits` | — | Covered: A grant blocks surrender until revoked. One page can return zeroed while another stays absent. The published size remains two pages. |
| M6 | `crates/platform/tests/memory_conformance.rs#m6_reacquire_before_handler_does_not_replay_native_store`; `crates/platform/tests/memory_conformance.rs#m6_published_remap_is_seen_after_dispatch_migration_round_trip` | — | Covered: Reacquiring a page does not authorize retry of an old store. After a host remap and migration, the worker reads the current page, not the recycled one. |
| M7 | `crates/platform/tests/machine.rs#m7_two_instances_sharing_code_survive_delayed_acceptance` | — | Covered: Two instances fault at the same PC and offset. A third instance can distinguish their saved identities after delayed delivery. A scheduler cannot read them. |
| M8 | `crates/cpu/tests/physical_matrix.rs#load_backing_failure_matrix_preserves_operands_and_diagnostics`; `crates/cpu/tests/physical_matrix.rs#missing_global_binding_and_value_are_redacted_native_backing_faults`; `crates/cpu/tests/physical_matrix.rs#stack_read_failure_does_not_replay_a_completed_overlapping_move`; `crates/cpu/tests/physical_matrix.rs#fetch_failure_is_redacted_and_preserves_completed_branch`; `crates/cpu/tests/physical_matrix.rs#uncertain_ram_store_is_nonrestartable_and_cannot_be_replayed`; `crates/cpu/tests/physical_matrix.rs#preissue_stores_report_original_width_and_never_commit_denied_bytes`; `crates/cpu/tests/physical_matrix.rs#logical_bounds_alignment_and_binding_denial_precede_page_walk_and_ram`; `crates/platform/tests/device_failures.rs#invalid_width_is_preissue_and_does_not_consume_the_armed_write`; `crates/platform/tests/device_failures.rs#uncertain_native_completion_is_reported_and_cannot_replay`; `crates/platform/tests/machine.rs#device_fault_has_precise_operands_and_physical_diagnostics` | — | Covered: Injected failures identify the failing transfer without exposing physical addresses. Logical bounds keep the original offset. An uncertain write cannot replay. |
| G1 | `crates/platform/tests/memory_conformance.rs#g1_two_grants_intermediary_death_selective_revoke_and_owner_death`; `crates/platform/tests/machine_grants.rs#native_grants_pass_through_a_mailbox_and_revoke_the_derived_mapping`; `crates/platform/tests/machine_grants.rs#release_requires_the_exact_grant_even_after_revocation` | — | Covered: Removing an intermediary preserves delegated access. Selective revocation spares a separate grant. Only an exact release frees a revoked slot. |
| G2 | `crates/platform/tests/machine_waits.rs#notify_commits_before_revoke_then_real_load_faults`; `crates/platform/tests/machine_waits.rs#g2_notify_first_waiter_survives_revoke_but_native_load_faults` | `crates/platform/tests/machine_waits.rs#revoke_commits_before_notify_and_delivery_faults_at_original_index`; `crates/platform/src/ownership/tests.rs#ownership::tests::wait_grant_cutoff_and_notify_commit_in_either_order`; `crates/platform/tests/machine_waits.rs#g2_revoke_first_waiter_preserves_notify_budget_for_second` | Covered: With two waiters, revoking one first leaves the notification for the other. Notifying first preserves the match but cannot authorize a later load. |
| C1 | `crates/platform/tests/machine_creation.rs#native_create_publishes_real_cpu_and_denies_replay`; `crates/platform/tests/machine_creation.rs#two_native_switches_compete_for_one_created_resident`; `crates/platform/tests/machine_creation.rs#native_create_rechecks_manager_authority`; `crates/platform/tests/machine_management.rs#c5_c8_native_grant_rechecks_authority_without_reloading_operands` | — | Covered: Creation consumes one approval. Of two cores trying to activate the same worker, only one succeeds. Suspension does not restore surrendered authority. |
| C2 | `crates/platform/tests/context_conformance.rs#c2_nested_exit_and_root_return_skip_running_scheduler_or_contain_core` | — | Covered: EXIT and root RETURN cannot resume their callers. Without a scheduler, an idle context runs with interrupts enabled or the affected core stops. |
| C3 | `crates/platform/tests/context_conformance.rs#c3_native_handler_death_preserves_pending_and_committed_retry` | — | Covered: Losing a handler preserves pending faults and earlier retry decisions. A replacement can accept the surviving work but cannot inherit an accepted fault. |
| C4 | `crates/platform/tests/machine_lifecycle.rs#release_discards_retired_cpu_and_stale_handles`; `crates/platform/tests/machine_lifecycle.rs#release_refuses_live_or_unauthorized_targets`; `crates/platform/tests/machine_creation.rs#release_removes_resident_and_allows_fresh_stack_lifetime`; `crates/platform/tests/machine_creation.rs#c4_native_switch_distinguishes_retired_and_released_lifetimes` | `crates/platform/src/contexts/lifecycle_tests.rs#contexts::lifecycle_tests::c2_c4_yield_exit_idle_fatal_and_released_identity`; `crates/platform/src/contexts/boundary_tests.rs#contexts::boundary_tests::exhausted_context_generation_never_wraps_back_to_a_stale_slot` | Covered: Only an authorized caller can distinguish retirement from release. Reusing the stack and context slot never makes an old reference valid again. |
| C5 | `crates/platform/tests/machine_management.rs#c5_c8_native_grant_rechecks_authority_without_reloading_operands` | — | Covered: A sibling drops authority during suspension. The resumed grant request and a request for a stale recipient both return UNAVAILABLE. |
| C6 | `crates/platform/tests/context_conformance.rs#c6_native_event_reads_remain_latched_across_preemption_and_pending_fault` | — | Covered: A second fault cannot overwrite an interrupted handler’s first report. The handler must resolve the first and accept the second before reading it. |
| C7 | `crates/platform/tests/context_conformance.rs#c7_unbound_authorized_scheduler_can_use_suspension_denied_to_unauthorized_domain` | — | Covered: A denied switch leaves the worker suspended. An authorized scheduler can activate it with the same reference and no route change. |
| C8 | `crates/platform/tests/machine_management.rs#c5_c8_native_grant_rechecks_authority_without_reloading_operands` | — | Covered: Changing the source buffer during suspension does not change the captured grant operands. The CPU still checks current authority when it resumes. |
| Q1 | `crates/platform/tests/irq_conformance.rs#q1_masked_refusal_successful_dispatch_and_nested_fault_keep_controller_state`; `crates/platform/tests/machine.rs#q1_irq_fault_retry_keeps_episode_and_pending_source_blocked`; `crates/platform/tests/machine.rs#refused_dispatch_leaves_mask_and_pending_source_unchanged` | — | Covered: After dispatch, a pending interrupt can precede the next fetch. Refusal preserves the active interrupt. A recovery fault with no safe route stops the core. |
| Q2 | `crates/platform/tests/device_failures.rs#wait_rechecks_work_when_an_irq_consumed_the_previous_wake` | — | Covered: A wake between the empty check and WAIT is handled. The idle loop checks for work again and observes a later wake. |
| Q3 | `crates/platform/tests/device_failures.rs#invalid_assignments_deny_without_touching_the_bank`; `crates/platform/tests/device_failures.rs#invalid_width_is_preissue_and_does_not_consume_the_armed_write`; `crates/platform/tests/device_failures.rs#uncertain_native_completion_is_reported_and_cannot_replay` | — | Covered: A stale handle or invalid width cannot change a device. A simulated write whose outcome is uncertain issues only once. |
| Q4 | `crates/platform/tests/irq_conformance.rs#q4_native_remote_activation_and_resuspension_stale_return`; `crates/platform/tests/context_conformance.rs#q4_later_suspension_remains_eligible_for_ordinary_dispatch` | — | Covered: After another core runs and suspends the worker, the old IRQ.RETURN fails. A normal SWITCH can still use the newer suspension. |
| Q5 | `crates/platform/tests/irq_conformance.rs#q5_pending_before_final_dispatch_runs_saved_handler_successor`; `crates/platform/tests/machine.rs#stale_irq_suspension_refuses_then_schedule_accepts_pending_before_fetch` | — | Covered: A second interrupt can run before the worker fetches. The persistent handler resumes at its saved successor without growing its stack. |
| Q6 | `crates/platform/tests/irq_conformance.rs#q6_event_reads_have_no_claim_or_completion_effects` | — | Covered: Reading source zero twice, even across completion, neither claims nor completes another request. The next source appears only after acceptance. |
| B1 | `crates/platform/tests/admission.rs#bootstrap_uses_checked_owned_read_only_bindings_and_reset_freshness`; `crates/platform/tests/admission.rs#reset_invalidates_old_execution_launch_provider_and_artifact` | `crates/platform/src/devices/boot_tests.rs#devices::boot_tests::boot_failure_contains_core_before_issue_and_warm_boot_uses_current_provision` | Covered: Boot reads the approved bindings and rejects writes and substitutions. Cold and warm resets invalidate prior execution. Mutating the input later has no effect. |
| B2 | `crates/platform/tests/admission.rs#offline_unsigned_bytes_are_owned_and_execute_standard_translation`; `crates/platform/tests/admission.rs#replacement_keeps_old_native_call_and_return_live`; `crates/platform/tests/admission.rs#rejects_substitution_before_start_and_rejects_imports`; `crates/platform/tests/admission.rs#linked_provider_replacement_preserves_outstanding_native_return` | `crates/platform/tests/admission.rs#linked_approval_rejects_compatible_substitution_transactionally` | Covered: Isolated unsigned Wasm runs. A compatible but unauthorized provider cannot start. Replacement affects future calls while a pending return keeps its original code. |

</details>

## Additional checked-request and differential tests

The workspace suite goes beyond the scenario list. Run it in both build modes:

```sh
cargo test --workspace --locked
cargo test --workspace --locked --release
cargo build --locked -p c1-lab
C1_LAB_BIN=target/debug/c1-lab node --test web/*.test.cjs crates/lab/tests/oracle.mjs
```

On macOS, install the [Wasm target](../README.md#run-the-lab) for the Rust
examples. To exercise the interface in WebKit, run `swift web/browser.test.swift`.
That test supplies its own HTTP responses, so it needs no running server.

[Request tests](../crates/platform/tests/request_boundaries/COVERAGE.md) cover
all 26 proposed [protected operations](../DRAFT2-ISA.md#63-protected-operation-abi--proposed-packing).
For each operation they check missing operands, fetch failure, refusal and
interrupts on either side of the refusal. The [family tests](../crates/platform/tests/)
also interrupt successful requests and check the effect on the next user of
the resource. For example, adding table capacity must not expose unwritten entries.

Three comparisons answer different questions:

| Comparison | What must agree |
| --- | --- |
| [Wasm against Node](../crates/lab/tests/seeded.rs) | Results, recognized traps and selected memory snapshots on both base and extension CPUs. |
| [Interrupts against a Rust model](../crates/platform/tests/reference_irq.rs) | Source selection, saved state, handler return and recovery after a failed fetch. |
| [Ownership against a Rust model](../crates/platform/tests/reference_ownership.rs) | Reads and writes through aliases, revocation and the order of wait outcomes. |

Node has no C1 interrupt controller. A matching Wasm result cannot establish
that a handler saved the right stack. Conversely, the native models cover
specific transitions, not a second implementation of the entire processor.

## Limits of the evidence

The simulator orders competing operations one at a time. These tests cannot
establish simultaneous hardware behavior, cache coherence or DMA completion.
The [audit](c1-audit.md) explains the remaining implementation limits.
[Draft 2 §10.3](../DRAFT2-ISA.md#103-reproduction-and-remaining-gates) lists the
independent checks still required before freezing the design.
