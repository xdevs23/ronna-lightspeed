# Conversation Forking

Forking shares blocks via the `conversation_blocks` junction — see [store.md](./store.md) for why blocks are shared and junction rows copied. This doc covers the fork-specific decisions.

## One transaction, one typed intent

A fork is a single `Store::fork_continuation(source, at_block, Continuation, model_override)` call that runs the entire operation in one transaction. The kind of fork is a typed `Continuation`:

- **`Rerun`** — fork up to a point, re-send the same input (regenerate).
- **`Edit(blocks)`** — fork up to a point, replace the user input with edited blocks.
- **`NewThread`** — start a detached conversation (no parent) from a point.

**Why one transaction:** forking was once frontend orchestration — several store calls stitched together with ad-hoc text reconstruction — which could leave a half-built fork if anything failed mid-sequence, and duplicated logic the scheduler should own. Collapsing it into one atomic store operation means the scheduler observes a fork as a single coherent change, and the three cases stay cleanly separated instead of branching through shared mutation code. See AUDIT.md item 9 and DECISIONS.md → "Fork Architecture".

**Why a typed enum over flags:** the three forks differ in what they do with the branch-point input, not in degree. An enum makes the cases exhaustive and self-documenting; boolean flags (`edit`, `newThread`, `background`) allowed nonsensical combinations.

## Quote targets are deep-copied for new threads

When a `NewThread` fork carries a quote that points back into the source conversation, the quoted block is copied as a **detached block** — a block row with no junction entry, reachable only by id.

**Why:** a new thread has no parent, so it must not depend on the source surviving. If the quote kept pointing at the source's block, deleting the source would orphan the new thread's quote. Detaching makes the fork self-contained.

## Branch points drive the UI

Conversations form a tree via `parent_id` (`ON DELETE SET NULL`). `branch_points` reports, per source block, how many child conversations diverge there, so the UI can show branch indicators. `unlink_conversation` clears `parent_id` to promote a fork to an independent conversation — a metadata-only change; shared blocks are untouched.
