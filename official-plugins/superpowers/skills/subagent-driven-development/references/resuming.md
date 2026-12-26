# Resuming From an Existing Ledger

Part of superpowers:subagent-driven-development. This plan's workspace
already has a ledger at `<workspace>/progress.md` (under ZeroFlow:
`$ZF_STAGE_DIR/sdd/<plan-basename>/progress.md`, plus the authoritative
host ledger mirrored at `.zeroflow/flows/<flow_id>/LEDGER.md`).

Always run `zf resume` first under ZeroFlow to check
`completed_nodes_do_not_rerun`, recent rulings, deferred minors, and the
latest checkpoint before trusting any local scratch or compacted summary.

If the ledger's first line names your plan file, tasks with a `Task <N>:
complete` line are DONE — do not re-dispatch them; resume at the first
task without one. A task whose last line is a fix round is mid-loop:
resume the loop at the next round. A ledger whose first line names a
different plan file — or a stray ledger at the old flat path
`.superpowers/sdd/progress.md` — is another plan's progress: leave it in
place and start your own, fresh.
