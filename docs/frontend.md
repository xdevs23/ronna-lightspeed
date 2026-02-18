# Frontend Architecture

## State Management

Pinia stores, each with a focused responsibility:

- **`chat`** — conversations, messages, stream state. Owns the delta handler and buffering logic
- **`models`** — per-provider model catalog. Loads providers in parallel, tracks per-provider readiness
- **`sessions`** — agent session state (draft/running/stopped)
- **`agents`** — agent messages and actions within sessions
- **`projects`** — tracked project list
- **`settings`** — user preferences (theme, etc.)

### Model Catalog (Async Loading)

Model listing happens per-provider in parallel. The `useModelCatalog` store fires `listModels()` for all provider instances concurrently via `Promise.allSettled()`. Each provider transitions through `loading` → `ready` | `error` independently.

Fast providers (Anthropic ~200ms, OpenAI ~200ms) populate the model picker immediately. Slow providers (Claude Code ~3s, involves an LLM call) load in the background — the UI shows a loading badge until they resolve. Models from resolved providers are visible and selectable while others are still loading.

The send button is gated on `catalog.isProviderReady(providerId)` — you can't send a message to a provider whose model list hasn't loaded yet (the provider might be misconfigured).

## Block-Based Composer

The composer uses a Notion/Gutenberg-style block model. Each block is a self-contained component that owns its layout:

- **`ComposerTextBlock`** — plain text input with auto-resize
- **`ComposerQuoteBlock`** — quoted text from assistant messages

Blocks are managed as an array. The composer renders blocks in order and delegates all type-specific behavior to the block component. There is **no type-conditional logic** in the composer itself — blocks are pluggable.

### Auto-Resize (webkit2gtk Workaround)

`field-sizing: content` is not supported in webkit2gtk. The JS `scrollHeight` hack causes width-to-height coupling issues. The working solution is a **hidden div overlay**: a sibling `<div>` mirrors the textarea content with `whitespace-pre-wrap break-words invisible`, sizing the container. The textarea is `absolute inset-0 w-full h-full`.

### Block Deletion Safety

Plain Backspace is never destructive on blocks — only `Ctrl+Backspace` deletes text blocks. This prevents accidental deletion while editing.

### Gutter Positioning

Drag handles and dismiss buttons are positioned **outside** the composer's ring container, not inside it. This prevents visual clutter and avoids interfering with text editing hit targets.

## Quote-Reply Flow

1. User selects text in an assistant message
2. `SelectionPopover` appears floating near the selection
3. User clicks "Quote" — selected text is inserted as a `ComposerQuoteBlock`
4. On send, quote blocks are serialized as markdown `> quoted text` before the user's message

## Tauri IPC Layer

`src/lib/tauri.ts` wraps all Tauri `invoke()` calls with typed functions. Two patterns:

- **Simple commands**: `invoke<ReturnType>('command_name', { params })` — straightforward RPC
- **Streaming commands**: Create a `Channel<T>`, set `channel.onmessage`, pass channel to invoke. Backend pushes events through the channel.

`sendChatMessage` and `providerPreflight` both use the channel pattern.

## Theme System

Design tokens live in `src/style.css`'s `@theme` block (Tailwind 4 syntax). Semantic color names (`bg`, `surface`, `border`, `text-primary`, etc.) are CSS custom properties with light/dark overrides:

- `:root` defines light theme values
- `.dark` class overrides them

The `@theme` block maps CSS vars to Tailwind utility classes: `--color-bg: var(--bg)` makes `bg-bg` a valid Tailwind class. Brand colors use the `ronna-*` scale (50–900, indigo-blue).

Typography: `Adwaita Sans` for body text, `Iosevka` for code. Both are bundled as local font files — no external font loading.
