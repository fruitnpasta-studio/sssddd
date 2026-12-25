# `sssddd` Agent Guidelines (Spec-Driven Development)

This repository is dogfooding its own **`s3d3` MCP server** as the source of truth for specifications and ideas.

## Automatic MCP Workflow
1. **Record new ideas through `pending_ops` immediately:** Whenever the user expresses a new feature, requirement, UI tweak, or design change in chat, automatically record it in `s3d3` via `s3d3_submit_op` (or `s3d3 op submit` + `s3d3 compact --force` / `s3d3 op land`). Never bypass `pending_ops` with direct `s3d3 spec req-add`.
2. **Read specs & ideas before editing:** Inspect `s3d3_tree`, `s3d3_list_ops`, `s3d3_context`, and `s3d3_impact` before modifying code so changes stay aligned with canonical specs and pending human ideas.
3. **Keep bindings accurate:** Bind newly created or moved symbols via `s3d3_bind`.
4. **Verify before finishing:** Always call `s3d3_verify` after code/spec changes to confirm zero broken links, zero param drift, and zero orphan anchors.
5. **Prior-decision conflict vs. intentional reversal:** When `s3d3` surfaces `PRIOR_DECISIONS` (with spec ID, `rev#`, and `YYYY-MM-DD` date) for a user's idea or question:
   - If the user seems **unaware** of the prior decision (e.g., *"where is X?"*, *"why is Y missing?"*, or accidentally contradicting an active rule), **stop before editing**, cite the exact spec ID and date (*"You asked on YYYY-MM-DD (SPEC#Rk) to ... — are you sure you want to bring it back?"*), and wait for confirmation.
   - If the user clearly **acknowledges** the prior decision and asks to change direction (e.g., *"can I bring back X?"*), treat it as normal development, update the spec in `s3d3`, and implement smoothly.
