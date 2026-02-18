# Conversation Forking

## Data Model

Conversations form a tree via `parent_id` (self-referential FK with `ON DELETE SET NULL`). Forking creates a new conversation that shares message rows with the source up to a specific point.

The junction table `chat_messages` is the key enabler. Messages are standalone rows — forking copies only junction entries, not message content. Two conversations sharing the same message row reference the exact same `messages.id`. This means:

- Forking is O(n) in shared message count, not O(n * content_size)
- Message content is never duplicated in the database
- Deleting a conversation removes its junction rows but the shared messages survive (other conversations still reference them)

## Fork Operations (Frontend)

The chat store exposes several fork variants, all built on `forkAndSend()`:

- **`editAndFork(messageId, newContent)`** — fork at the message before `messageId`, send `newContent` as a new user message. Used for "edit and regenerate."
- **`forkDuplicate(messageId)`** — fork at the message before `messageId`, re-send the original message. Used for "regenerate with same input."
- **`forkSwitchModel(messageId, model)`** — fork with a different model, re-send the original message. Used for "try with a different model."
- **`forkNewThread(messageId)`** — create a fresh conversation (no parent), send the original message. Used for "start new thread from this message."

All variants support `{ background: true }` to fork without switching to the new conversation.

## Branch Points

The UI shows branch indicators on messages where forks diverge. `branch_points(conversation_id)` computes this by:

1. Finding all child conversations (`parent_id = conversation_id`)
2. For each child, finding the last junction row whose `message_id` also exists in the parent's junction table (the divergence point)
3. Grouping by that message ID with a count

This gives the UI: "message X has 2 branches, message Y has 1 branch."

## Unlinking

`unlink_conversation(id)` sets `parent_id = NULL`, detaching a fork from its parent. The shared messages remain — it's just a metadata change. Used when the user wants to treat a fork as an independent conversation.
