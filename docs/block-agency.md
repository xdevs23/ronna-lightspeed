# Block Agency — Blocks Act, the Orchestrator Ratchets

Status: design, accepted. Governs the restructure of turn orchestration, tool driving,
metadata driving, and block→neutral rendering. Supersedes the "unanswered blocks"
heuristic and the stop-reason continuation branching. Read together with DECISIONS.md
(Provider Bus Architecture, Reactive Scheduler) — the amendments in §11 are part of this
design.

---

## 1. The principle

A block is not a passive record the runtime interprets by type. Every block answers one
small uniform interface — *who owes my next move? do my own work; am I done?* — and the
orchestration machinery shrinks to a **ratchet**: it drives those hooks blindly, forward,
and fires a model turn only when the ratchet drains to a tail that awaits the model.

The machinery (scheduler, actor, stores, bus) **never branches on block type and never
names a domain concept** — no "tool", "approval", "title" in generic code, not even in
comments. Behavior lives ON the block; adding a block kind never edits the machinery.

The payoff is structural: intents slot into the lattice instead of being welded on.
Dangling tool calls park the ratchet (no pre-stream guard needed), interrupts cap the
frontier (no special case), permission gating is a block that parks the turn (no new
lifecycle), a fan-out is N blocks each owning its step. Cases nobody explicitly coded
still work because they are implied by the shape.

## 2. The Agency trait

One trait, implemented by every block kind, all hooks defaulting inert:

```rust
pub enum Awaiting { Model, System, User, OutOfBand }
//  Model     – a model turn is warranted (user text, tool results, harness messages)
//  System    – the backend owes out-of-band work (an unresolved call, a pending request)
//  User      – a human owes a chat reply (an interactive call)
//  OutOfBand – a human owes an out-of-band UI action (an approval); parks exactly like
//              User, the frontend additionally disables the chat box. (Named OutOfBand,
//              not None: Some(Awaiting::None) reads as Some(None) — an audit-flagged trap.)
// Returning Option::<Awaiting>::None (no ask at all) makes the block invisible
// to every gate — the default.

pub enum GateDecision { Proceed, Refuse { reason: String }, Defer }

pub trait Agency {   // native async fn (closed enum, static dispatch — no async_trait dep)
    /// Who owes the next move, by this block's nature. Default: no ask.
    fn awaiting(&self) -> Option<Awaiting> { None }

    /// Vet this block before run(). Default: Proceed. Refuse → an error block is
    /// recorded, run() is skipped, the model re-plans. Defer → the gate has already
    /// parked out-of-band clearance (it appended whatever must clear first) and run()
    /// is skipped; the deferred body resumes via the redispatch walk.
    async fn gate(&self, ctx: &AgencyCtx) -> GateDecision { GateDecision::Proceed }

    /// Do this block's OWN work and report doneness. true = complete, the cursor may
    /// advance past me. false = still owed, park the cursor here, re-drive next tick.
    /// The doing and the done-signal are the same code — there is no separate
    /// fulfillment predicate to drift out of sync. A block returning false MUST be
    /// safe to re-run (the cursor re-drives it, inclusively on resume).
    async fn run(&self, ctx: &AgencyCtx) -> Result<bool> { Ok(true) }

    /// Deferred-work routing: the block id to route the redispatch walk to next, or
    /// None to stop. Pure routing off this block's own recorded data; returns None
    /// once nothing is left to do — that IS the walk's idempotency guard.
    fn post_gate_id(&self, ledger: &[Block]) -> Option<i64> { None }

    /// The deferred work itself, run when the walk unwinds to this block. Default no-op.
    async fn run_post_gate(&self, ctx: &AgencyCtx) -> Result<()> { Ok(()) }
}
```

`AgencyCtx` hands in exactly the blind collaborators every implementer may need — the
store handle and the event bus — never a domain service. A block that needs a subsystem
(the tool runner, the task queue) **emits an event**; the subsystem that owns the
collaborator acts. (Best-practice: collaborators are handed in or asked for over the
bus, never resolved from a global.)

### 2.1 The typed block layer

Blocks are stored relationally and currently surface as a generic
`Block { block_type: String, fields }`. Agency needs behavior per kind, so a typed
layer is introduced: a closed **`enum BlockKind`** parsed from the generic block, with
one variant per block type, each variant's behavior implemented in **its own module**
(`agency/tool_call.rs`, `agency/text.rs`, …). The enum's trait impl is pure one-line
dispatch — no logic in the dispatch site, ever.

**Rejected alternative — trait-object registry** (runtime `register_block_type`):
buys open-world extension we have deliberately ruled out (no plugins), costs dynamic
dispatch, `Any`-casting at the seams, and losing exhaustiveness checking — the compiler
telling you "you added a block kind and forgot its agency" is worth more than a
registration idiom borrowed from a dynamic language. The closed enum IS the register:
adding a kind = adding a variant + a module; the compiler enforces completeness.

Trivially-inert kinds (no ask, no work — pure records) may share one module of unit
types (`agency/records.rs`): each remains its own type with its own trait impl, so the
compiler still forces a decision the moment one gains behavior — at which point it
graduates to its own module. What is forbidden is sharing *behavior* across kinds or
letting logic accrete at the dispatch site, not sharing a file between empty impls.

### 2.2 Per-block agency (initial assignments)

| Block | awaiting() | run() |
|---|---|---|
| user `text` / `quote` / `code` | Model | inert |
| assistant `text` / `thinking` / `code` | — | inert (a finished turn awaits nothing) |
| `tool_call` (regular) | System | emit a `ToolCallReady` wakeup; **false** until a result/error with this `tool_call_id` follows, then true. This IS the "don't stream while calls dangle" guard — the cursor parks here. |
| `tool_call` (interactive) | User | inert-true (the human owes the result, not the system) |
| `tool_result` / `tool_error` | Model | inert |
| `status` (interrupted, …) | — | inert — caps the frontier, no turn fires past it |
| `streaming_*` | — | inert (ephemeral UI tails) |
| `system_prompt` | — | inert |
| `date_marker` | — | inert — the ledger's calendar line (`Current date: YYYY-MM-DD (Weekday)`, System-grouped on projection). Inserted by the user-append transaction when the local date changed, BEFORE the user message that owes the turn; the ratchet sails past it. See DECISIONS.md "The Date Marker". |
| approval request | OutOfBand | inert; `post_gate_id` routes to the call **only after** an approved decision exists and the call has no result yet |
| approval decision | OutOfBand | inert; approved → routes to the request (→ call) while unresolved; denied → routes nowhere |
| metadata `title_request` | System | emit fulfillment wakeup; false until the response block lands |
| metadata `title_response` | — | inert |

`interactive` is stamped on the tool_call block at insert (a fact about the tool at
execution time, read from the tool definition by name) so the block answers from its own
data on replay — never a tool-name match in generic code.

## 3. The processed cursor

One persisted field per conversation: the **cursor** — how far the ratchet has CONFIRMED
driving. Each tick:

```
for block in ledger where position >= cursor:      // inclusive re-drive on resume
    done = block.run(ctx)                           // Err: log, break WITHOUT advancing
    if !done { break }                              // park: re-drive next tick
    cursor = block.position; persist
```

- **Behind the cursor = confirmed, never touched again.** Resume is O(tail).
- **The cursor drives EVERY block** from the frontier; model/user-owed and inert blocks
  return the trivially-done default so it sails past them. Only a genuine not-done
  (unresolved call, pending async work) parks it. The model-turn decision is NOT the
  cursor's concern (see §4) — this is what lets system work behind a model-owed block
  still be driven.
- **Inclusive resume**: a crash drops in-memory effects (listeners, futures); re-running
  the cursor's own block re-registers/re-emits them. Every `run()` is therefore
  idempotent, keyed on durable state ("is my next block / my result already present?").
- **Starvation contract (explicit)**: a never-done block parks the cursor forever and
  starves everything behind it. Acceptable ONLY because every real `run() -> false`
  block has an out-of-band completion path (a tool result, a task completion) that
  eventually lands. This is the single-cursor placeholder until a richer async ledger;
  it is documented, tested, and not a surprise.

### 3.1 Persistence & ordering

- Column `conversations.last_processed_block_id` — the ONE mutable single-field write
  on a conversation's orchestration state. Everything else stays append-only/immutable
  (DECISIONS.md "Block storage is permanent and immutable once promoted" — untouched).
- **Ledger position is the junction order** (the sequence `list_blocks` yields). The
  cursor anchors on the junction row, which is strictly monotonic within a conversation
  regardless of how forks share block rows.
- **Crash windows are safe by ordering**: `run()`'s own append commits before the loop
  persists the cursor, so a crash between the two leaves the cursor BEHIND a persisted
  block — the inclusive re-drive re-runs an idempotent, now-done block and advances.
  The cursor can never advance past a block that did not persist (it only ever takes
  values of blocks it iterated from the ledger).

### 3.2 Forks

A fork initializes its cursor to **min(the source's confirmed cursor, the last
inherited ledger position)**, in the fork transaction. Inherited history is confirmed
only insofar as the SOURCE confirmed it — stamping the fork's cursor past a block the
source never drove to done is a skip-ahead (a dangling call would be declared
confirmed: the forbidden state, and it renders as an unpaired tool use on the wire
forever). Capped at the source's cursor, the fork's own first drive re-drives from
there and heals anything the source had not yet settled, exactly as the source itself
would. Re-deriving from 0 would also be correct (every run() is idempotent) but wastes
a full-ledger drive per fork.

## 4. The frontier gate — the model-turn decision

> A model turn is owed **iff** the cursor reached the LAST block (nothing parked it —
> every tool call resolved, every system-owed step done) AND that block's
> `awaiting() == Model`.

One forward read at the ratchet's terminus. There is **no backward scan** anywhere — not
"latest unanswered block", not "latest ask", not a SQL heuristic.

**Why (the latent stall bug).** A turn with three parallel tool calls produces results
that land staggered at the end of the ledger. Any backward/latest-oriented read sees a
LATER sibling's result (awaiting model) while an EARLIER call still dangles and
green-lights a turn → a request with a tool call that has no result → ill-formed →
mis-read as a completed turn → stall. The frontier gate cannot express this state: the
dangling call parks the cursor, the cursor never reaches the tail, no turn fires until
the last result lands — then exactly ONE turn runs against the complete set. The
`get_unanswered_blocks` SQL heuristic is this bug class one staggered result away; it is
**deleted**, along with the `find_pending_tool_calls` pre-stream guard (subsumed: a
pending call parks the cursor by construction).

**One stream per gate firing, no inner loop.** The gate fires `BlocksReady`; the
provider streams once; ingestion lands blocks; the DB change re-ticks the ratchet.
Continuation is the ledger's shape, never a loop in the turn path — a loop bypasses the
single arbiter and re-runs the model on its own output.

## 5. Latch ⊥ ledger

The latch answers "may I ENGAGE this conversation?" — in-memory `Signal<bool>`,
boot-latched, exactly as today. The ledger answers "is there anything to do?" — the
frontier gate. They are orthogonal:

- **A normal stream end does NOT re-latch.** The resting state of a finished
  conversation is *unlatched + ledger owes nothing*. The current
  `handle_stream_done` → `latched = true` on end_turn conflates the two axes and blocks
  any flow where system work lands new model-owed blocks after a turn (metadata
  consequences, task completions, fan-outs). It is removed; nothing replaces it.
- The latch moves on: **unlatch** — explicit user intent only (promote, append, fork,
  unlatch command); **latch** — boot (the signal's initial value), the user's interrupt
  (their explicit stop), and an unrecoverable provider client error (a request WE built
  wrong fails identically on every retry; latch and surface it, never auto-retry).
- **The latch gates EVERYTHING — a short-circuit into nothingness.** While latched,
  the orchestrator does nothing at all: no cursor advance, no block `run()`, no
  redispatch walk, no tool execution, no turn. This is the operator's ruling and the
  point of the latch: on application launch every conversation is boot-latched, and
  nothing — including stale committed work like an unresolved tool call from the
  previous session — may run in a burst without explicit user intent. Consequences,
  accepted and designed-for: an interrupted conversation's dangling call stays
  dangling while latched and heals on the next unlatch (the ratchet parks on it,
  re-emits, the runner executes — user intent is what resumes the world); a fork taken
  meanwhile is protected by the §3.2 cursor cap, never by an assumption that the
  dangle was settled. *Rejected alternative — "a latched conversation finishes what it
  owes" (system work ungated, only turn-firing latched):* rejected because launch-time
  bursts are exactly the hazard — boot-latched conversations executing side-effectful
  tool bodies with zero user intent. Completion-of-committed-work is NOT exempt from
  the latch here; it merely resumes first on unlatch.

**Rejected alternative — latch as "turn finished" marker**: it made the latch a second,
shadow copy of "work due", which the state broadcaster then had to reconcile. One axis
per concept.

## 6. Wakeups: truth is durable state, events are prompts to re-derive

A `run()` that needs a subsystem emits a bus event and returns its doneness. The event
carries IDs, never payloads-as-truth. The consumer re-reads the ledger and acts iff the
durable state still calls for it:

- **Duplicate event** → the consumer's ledger check makes it a no-op.
- **Lost event** → harmless: the block is still not-done, the cursor is parked on it,
  and the next tick's re-drive re-emits. The ratchet is the retry loop; no delivery
  guarantees are needed from the bus.

This rides the existing `EventBus` (broadcast fan-out) unchanged. **Deliberate
deviation from a strict declare-and-raise bus**: broadcast semantics mean an event with
no live subscriber is dropped silently. That is safe here *because* of the re-emit
property above — correctness never depends on delivery. (A strict bus's raise-on-
unclaimed is a debugging affordance, not a correctness requirement; revisit only if a
future event carries an awaited effect with no parked block behind it — which this
design forbids anyway.)

### 6.1 The tool inversion

The tool-call block holds no registry and executes nothing. The pipeline inverts:

- `tool_call.run()` emits `ToolCallReady { conversation_id, tool_call_id }` and returns
  false until the result lands.
- The **tool runner** (the existing per-conversation tool pipeline, restructured)
  subscribes, re-reads the ledger, **skips a call that already has a result/error**
  (ledger-keyed idempotency), executes, appends the result block — whose insertion is
  itself the next tick's wakeup.
- The runner is the **single place a tool body executes** — therefore the single
  enforcement chokepoint. The approval check (§7) lives here and nowhere else, so no
  emitter path (cursor re-drive, redispatch walk, stale wakeup) can route around it.
- The in-process `IN_FLIGHT` set stays, as the runner's same-process concurrency guard
  (the reactive loop can re-fire before the result row commits). It is an optimization
  guard; the ledger check is the correctness guard.
- **The live-tail drive.** When a streamed tool-call block is inserted — at EVERY
  insert site: the ingestion path (all HTTP providers) and the actor's ToolCallReceived
  handling (subprocess providers) — the inserting site drives that block's `run()`
  once, immediately —
  insert-first, then act. The drive is orchestration, so it honors the latch (§5): a
  latched conversation (an interrupt racing a mid-stream insert) records the block and
  drives nothing — the dangle heals on the next unlatch via the cursor. This is what
  keeps PARALLEL sibling calls parallel: each call
  emits its wakeup at insert, so the runner executes all siblings concurrently. The
  cursor's re-drive is the recovery/retry path, not the primary trigger — on its own it
  would serialize siblings (it parks on the first unresolved call and never reaches the
  second until the first resolves; correct for turn-gating, wrong as the sole execution
  trigger). Two triggers, one chokepoint: the runner's ledger idempotency collapses them.

## 7. Gating and approval — falls out, no new lifecycle

Ships fully wired (blocks, agency, walk, chokepoint, tests). No tool is gated yet and
no approval UI exists — the interface is there; the first consumer (sandbox escalation
is the natural one) is a block registration, not a machinery change.

1. A gated tool's call block is inserted (**insert-first — a block is ALWAYS in the
   ledger before any hook runs on it**; that is what lets the gate reference the call's
   REAL id, never a predicted one). **Gate resolution runs at the runner chokepoint**,
   transported by the ordinary `ToolCallReady` wakeup: the runner owns the tool
   registry, so it consults the tool's gate before the body. A deferring gate appends
   the **approval request block** (`for_block_id` → the call, reading its real id off
   the ledger) and does not execute; the request awaits `None` → the turn parks, chat
   box disabled. Idempotent per tick: an open (undecided) request already present means
   the gate already spoke — re-received wakeups append nothing and execute nothing.
   *Rejected alternative — the block's own `gate()` emitting a future-carrying bus
   event the runner resolves:* our bus deviation (§6) explicitly forbids events whose
   effect is awaited — a dropped gate event would hang the turn, which is the exact
   hang-bug the re-emit property exists to make impossible. Routing the gate through
   the same wakeup + ledger-idempotency machinery keeps every bus event fire-and-forget.
   The Agency `gate()` hook remains on the trait for blocks whose vetting is answerable
   from `(store, bus)` alone; the *tool-definition* gate is the runner's.
2. A human decision lands as an **approval decision block**. Approved → its
   `post_gate_id` routes the walk to the request, the request routes to the call, the
   walk unwinds calling `run_post_gate` — which is just the call's own `run()` (the
   SAME single execution path; there is no second one). Denied → the decision routes
   nowhere; the submit handler appends the call's tool error in the same step (the
   model reads why and re-plans).
3. **The redispatch walk** (in the ratchet, ungated by the model-turn axis): anchored on
   the LATEST block each tick; if it routes (`post_gate_id` != None), follow the chain
   to the terminus and unwind. Routing predicates are keyed on the **specific**
   originating `tool_call_id` and short-circuit once its result exists — so re-driving
   the walk every tick cannot double-fire, and an UNRELATED result landing after the
   decision cannot wrongly settle it (id-keyed, never kind-keyed — the by-kind match is
   a known regression trap, pinned by test).
4. The runner chokepoint holds a gated body unless *an approval request exists for the
   call AND an approved decision covers it* — "deferred-and-not-yet-approved" — so a
   conditionally-gated tool that proceeded without deferring (no request exists) still
   runs, while a deferred one can never run unapproved via any path.

Schema: two new block types (`approval_request`, `approval_decision`) with their
content tables (`for_block_id`; decision + optional `system_reason` / `user_reason` —
who denied is structural, two fields, not a string + flag), plus
`block_tool_call.interactive`.

## 8. Metadata rides the same lattice

The metadata ledger keeps its own table and its own actor, but the bespoke two-watcher
machinery (policy watcher + fulfillment watcher with a hand-rolled "unanswered request"
query) collapses onto agency: a `title_request` block awaits System; its `run()` emits
the fulfillment wakeup and reports done when its `title_response` landed; the metadata
actor becomes the SAME generic ratchet instantiated over the metadata ledger (own
cursor field on the metadata side). Policy (when to insert a request) stays where it
is — expressing intent by appending a block is exactly the model. One machinery, two
ledgers; the fulfillment side stops knowing what a "title" is.

## 9. Block-owned projection into the neutral layer

The boundary language between blocks and providers is the neutral
`Message`/`ContentPart` layer — that stays, unchanged, as does the ProviderModule's
ownership of neutral→wire (DECISIONS.md "Two Representation Layers Per Block" is not
disturbed). What moves: **which parts a block contributes** is currently decided by two
central type-ladders in `llm/render.rs` (`render_block`, `render_group`) — the same
"machinery owns the projection decision" smell the agency work removes everywhere else.

Adopted, adapted to our grouping model:

```rust
/// On the typed block: the neutral parts this block contributes to its message
/// group, or None (invisible to the model). The block owns WHAT it says;
/// the generic grouping pass owns message boundaries and roles.
fn llm_parts(&self) -> Option<Vec<ContentPart>>;
```

- The grouping pass (contiguous-role → one message) stays generic and central — it is
  structure, not per-type knowledge.
- **Rejected alternative — full per-block message projection** (each block returns a
  complete neutral Message): our grouping semantics are role-contiguity, not per-block
  messages; porting that shape would change message boundaries on the wire for zero
  benefit. Parts-per-block removes the type ladder while preserving grouping — and the
  richer future (a quote block contributing a structured citation part a capable
  provider renders natively, instead of being pre-flattened to `> text`) becomes a
  block-local change.
- **Byte-identical wire is the acceptance gate**: golden tests pin that every existing
  ledger renders to exactly the same neutral messages before and after (the discipline
  proven in the reasoning-subsystem work).

## 10. What gets deleted

- `store::get_unanswered_blocks` (the SQL heuristic) — both consumers (scheduler,
  state broadcaster) move to the cursor/frontier read; `work_due` = "the frontier owes
  a turn or the cursor is parked".
- `find_pending_tool_calls` as a pre-stream guard in `handle_blocks_ready` (the store
  method may live on for display; the guard is gone).
- The `StopReason` branching in `handle_stream_done` (re-latch on end_turn, the
  ToolUse special case). Stop reason remains recorded data and error-surfacing input;
  it drives no continuation.
- The tool pipeline's scan-for-pending loop as the execution *decision* (the runner
  remains as the execution *subsystem*).
- The metadata fulfillment watcher's bespoke unanswered-request query.
- The type-ladders in `render.rs` (§9).

## 11. DECISIONS.md amendments (ratified with this design)

1. **"Stop Reason and Turn Continuation"**: the action table is replaced — stop reason
   is recorded and surfaced; continuation derives from blocks via the frontier gate.
   (This resolves the internal tension with "Turns Don't Exist", in that section's
   favor.)
2. **"Latching Is Session-Scoped"**: gains the explicit rule that a normal stream end
   never re-latches; latch movers are enumerated (boot, interrupt, client error ↔
   user-intent unlatch).
3. **"Reactive Scheduler"**: the `get_unanswered_blocks` snippet is replaced by the
   cursor drive + frontier gate; the invariants gain "the model-turn decision is a
   forward frontier read; a backward latest-ask scan is a known bug class".
4. **"Tool Call Lifecycle"**: pickup decision moves onto the block (`run()` wakeup);
   the runner chokepoint + ledger idempotency are documented; `IN_FLIGHT` reframed as
   the in-process guard.
5. New section pointing to this document for the Agency trait, the cursor, and gating.

## 12. Test plan

Comprehensive, adversarial, and aimed at the known pitfalls of exactly this
architecture. Grouped by doubt area; every group is required, not aspirational:

**A. Owed-set equivalence (per block kind).** For EVERY BlockKind: `awaiting()` and
`run()`'s bool match the table in §2.2. Adversarial cases: an UNRELATED tool result
(different id) must NOT settle a call or close an approval route (the by-kind trap);
an interactive call emits no wakeup; a status tail is frontier-capping but cursor-inert.

**B. The parallel-call stall regression (the flagship).** Three parallel calls; results
land staggered later-ids-first: no turn fires while the earliest dangles, the cursor
parks ON the dangling call; the final result lands → exactly ONE turn against all three
results. Plus the in-order baseline and the single-call case.

**C. Cursor × redispatch exactly-once.** Full gated flow driven by the REAL tick
(cursor walk AND redispatch walk both touching the approval blocks, many ticks): the
body runs EXACTLY once; both paths emit wakeups (assert ≥2 emitted) and the runner's
ledger idempotency collapses them — proving idempotency, not a lucky single wakeup.
Deny path: many ticks, zero executions, one error block. Crash mid-flow (cursor reset +
fresh in-memory state): replay never re-runs the body.

**D. Multiple parked blocks.** Two parked blocks: the second is not driven while the
first parks, IS driven once the first completes; a fan-out's later steps get their
work submitted BEFORE the first park (requests precede the parked waits, so external
work runs in parallel); the never-done-first starvation contract asserted explicitly.

**E. Cursor persistence ordering.** Crash after a run()'s append but before the cursor
persist: re-drive duplicates nothing, loses nothing. The cursor can never take a value
not present in the ledger (spy-asserted). Re-driving EVERY block inclusively, repeatedly,
changes nothing (full-ledger idempotency sweep).

**F. Frontier gate shapes.** User-text tail fires; assistant tail rests; status tail
rests; approval-request tail rests (awaiting None); empty ledger rests; a mid-ledger
model-owed block behind later system work does not mask that work.

**G. Latch orthogonality.** Latched: cursor never drives, gate never fires, nothing
appends. Stream end: latch unchanged, next user message needs no unlatch-dance.
Interrupt: latches + status block caps the frontier; a following user message runs again.

**H. Forks.** Cursor initialized to the inherited tail in the fork transaction; Edit /
Rerun / NewThread each: first tick drives only the new tail, no re-execution of
inherited calls, junction-shared blocks undisturbed.

**I. Metadata.** Request block parks its own ratchet, response settles it; duplicate
fulfillment wakeups collapse; conversation cursor and metadata cursor never interact.

**J. Projection goldens.** Every existing block shape renders byte-identical neutral
messages via `llm_parts` vs. the old ladders, across all providers' wire tests.

A shared **frontier oracle** test helper (drive a bare ledger's run() walk, report
whether a turn is owed) keeps unit tests off the full actor setup.

## 13. Staging

One restructure, landed as reviewable stages, each leaving the tree green:

1. **Typed block layer + Agency trait** (enum, per-kind modules, inert defaults,
   §2.2 assignments; no consumer switched yet) + test group A.
2. **Cursor + frontier gate + latch fix**: schema migration (cursor column,
   `interactive` column, approval tables), scheduler restructure, heuristic/guard/
   stop-reason deletions + groups B, E, F, G, H.
3. **Tool inversion + gating + redispatch walk** + groups C, D.
4. **Metadata collapse** + group I.
5. **Block-owned projection** + group J.
6. DECISIONS.md amendments land with the stage that makes each true.
