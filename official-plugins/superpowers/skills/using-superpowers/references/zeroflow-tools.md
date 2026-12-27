# ZeroFlow Tool & Artifact Mapping

When running inside a **ZeroFlow** managed workflow, Superpowers skills keep 100% of their original engineering discipline while mapping tools, artifacts, scratch files, and human approvals to ZeroFlow's host-enforced guarantees:

## Tool Mapping

| Superpowers Concept | ZeroFlow Equivalent |
| --- | --- |
| Read / search / edit / run shell | Native runtime tools (`Read`, `Grep`, `Glob`, `Edit`, `Write`, `Bash`) |
| Ask human partner / get approval | `mcp__zeroflow-ui__zf_ask`, `mcp__zeroflow-ui__zf_review_request`, `mcp__zeroflow-ui__zf_permission_request` (CLI fallback: `zf ask`, `zf review request`, `zf permission request`). **These tools block until the human resolves the request and return the result directly. Never route to `error` or poll with `sleep`.** |
| Load a skill | Read `"<Skill Directory>/SKILL.md"` from `ZF_SKILLS_DIR` (or `skills/<name>/SKILL.md` under `ZF_PACKAGE_ROOT`) |
| Run a bundled script | Run via interpreter: `bash "<Skill Directory>/scripts/<name>"` or `node "<Skill Directory>/scripts/<name>"` |
| Dispatch parallel / task subagents | Workflow DAG (`sdd-execute` dynamic split via `zeroflow-plan/v1`) or runtime subagents inside an isolated worktree |
| Progress ledger / rulings / deferred minors | `zf ledger add --kind ruling\|milestone\|deferred_minor --summary "..."` (mirrored to `.zeroflow/flows/<flow_id>/LEDGER.md`) |
| Compaction / handoff checkpoint | `zf checkpoint create --trigger context_pressure --summary "..."` (auto-run on `PreCompact`, restored via `zf resume` & `SessionStart/compact`) |
| Final verification & node closure | `zf artifact register` + `zf node finish --output <exit_id> --summary "..."` (exit code `3` = fix missing items immediately) |
| Session diagnosis / retrospective | `zf journal summary\|spans\|export` + `zf rsi analyze\|propose\|verify` (human-only `approve`/`apply`/`rollback`) |

## Artifact Storage Rules (ZeroFlow Vault Compliance)

**NEVER write design docs, plans, scratch workspaces, or diagnosis bundles into `docs/superpowers/`, `.superpowers/`, `~/.superpowers/`, or directly into `.zeroflow/`.**

| Artifact | Original Superpowers Path | ZeroFlow Required Path & Command |
| --- | --- | --- |
| Design spec (`brainstorming`) | `docs/superpowers/specs/YYYY-MM-DD-*.md` | Stage at `$ZF_STAGE_DIR/design-spec.md`, register via `zf artifact register --name design-spec --from "$ZF_STAGE_DIR/design-spec.md"`, approve via `zf_review_request` |
| Visual brainstorm scratch | `.superpowers/brainstorm/` | Auto-placed at `$ZF_STAGE_DIR/brainstorm/` when omitting `--project-dir` |
| Implementation plan (`writing-plans`) | `docs/superpowers/plans/YYYY-MM-DD-*.md` | Stage at `$ZF_STAGE_DIR/impl-plan.md` (with `zeroflow-plan/v1` block), register via `zf artifact register --name impl-plan --from "$ZF_STAGE_DIR/impl-plan.md"`, approve via `zf_review_request` |
| SDD workspace & review packages | `.superpowers/sdd/<plan>/` | `scripts/sdd-workspace` automatically uses `$ZF_STAGE_DIR/sdd/<plan>/`; sync rulings/milestones/minors to `zf ledger` |
| Code patch & task review report | git diff / markdown reply | `zf artifact register --name code-changes\|fix-patch --from-git` & `zf artifact register --name review-report --from "$ZF_STAGE_DIR/review-report.md"` |
| Finish report | markdown reply | Stage at `$ZF_STAGE_DIR/finish-report.md`, register via `zf artifact register --name finish-report`, approve via `zf_review_request` |
| Diagnosis / RSI workspace | `~/.superpowers/diagnosing-superpowers/<id>/` | `$ZF_STAGE_DIR/diagnosing/<flow_id>/`; read `zf journal`; register `retrospect-report`; submit grounded proposals via `zf rsi propose` + `zf rsi verify` |
| Read-only flow mirror | — | `.zeroflow/flows/<flow_id>/` is host-managed read-only; inspect via `zf artifact read` |

## Zero-Jargon User Experience

When speaking to the human partner via `zf_ask` or status summaries, use plain, concise Chinese and hide internal terms (`DAG`, `Harness`, `Loop`, `node_key`, `IPC`, `CSO`). Put the recommended choice first with `（推荐）` and explain the practical trade-off in one sentence.
