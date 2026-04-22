# Next Up

## Architectural pass: structural enforcement of the reactive pattern

Context: commits `98f3093` + `eeaa7be` shaped the fork/create flow into fire-and-forget mutations with reactive ingestion, but the pattern lives in *convention* not *structure*. The goal now is to make the shape of the code itself refuse the wrong pattern — inspired by the context-receiver / `Write<T>` / `Query<T>` split in the cashew backend.

Ground rules decided with the user:
- Events stay in-memory. Rejected: backing the reactor table with SQLite rows (misuses the database).
- The guidance propagates through code shape, not just DECISIONS.md. Rules alone drift; structural enforcement doesn't.

Specific directions to explore (not yet committed):
- Split mutation vs. query surfaces so mutations structurally cannot return data.
- Make the reactive path the only way to observe state downstream of a mutation.
- Introduce capability types so IPC commands can only emit intent, never hold actor refs or call schedulers.

## Deferred cleanups from the fork pass

- `Store::fork_conversation` (legacy, used only by `forkSwitchSearchProvider`) duplicates the conversation-insert logic the new helpers encapsulate. DRY against `insert_conversation` / `copy_junction_up_to`.
- `chat.ts::remove()` still does imperative list filtering. Now that `ConversationsChanged` refetches, this can become fire-and-forget.
- `ChatView.vue::onSubmit` reads `chat.activeConversationId` right after `await chat.create()`. Relies on `ConversationCreated` arriving before the next line executes. Tighten when the create flow is revisited.

## GUI verification pending

Unit tests cover all three `Continuation` paths including the detached-block quote-survival invariant. No runtime webkit2gtk verification of the UI for:
- Edit submits all blocks in a user group (not just one)
- NewThread with a quote, delete source, confirm quote text still renders
- Conversation list reactively updates on create/delete via `ConversationsChanged`
