# Frontend Architecture

The UI is a **projection of persisted state**, not an owner of it. It mutates blocks through Tauri commands and reacts to coarse `BusEvent`s by refetching — it never holds conversation state that the backend doesn't. See [streaming.md](./streaming.md) for why.

## Model catalog loads per-provider, independently

Each provider's model list loads concurrently; each transitions through its own phase (`loading` → `ready` | `error`). Fast providers (HTTP, ~200ms) populate the picker immediately while slow ones (Claude Code involves an LLM call, ~3s) resolve in the background, and models from ready providers are selectable while others are still loading.

**Why per-provider phases instead of one global "models loaded":** one slow or misconfigured provider would otherwise block the entire picker. Independent phases also let the picker surface a provider-specific recovery action — e.g. Kimi whose OAuth token has expired shows a "Sign in" affordance instead of silently appearing empty.

## Block-based composer

The composer is a Notion/Gutenberg-style array of self-contained blocks (text, quote). It renders blocks in order and delegates all type-specific behavior to the block component — there is **no type-conditional logic in the composer itself**.

**Why:** new block types should be added by writing a component, not by extending a switch in the composer. The composer's only job is ordering and orchestration.

### webkit2gtk constraints

The Linux WebView lags mainstream engines, which forces two non-obvious choices:

- **Textarea auto-resize uses a hidden-div overlay**, not `field-sizing: content` (unsupported) and not the `scrollHeight` hack (couples width to height). A sibling `<div>` mirrors the content invisibly to size the container.
- **Events reach the frontend only via IPC `Channel`**, never `app.emit()` (silently dropped). This is why the whole bus is channel-based — see [pitfalls.md](./pitfalls.md).

### Block deletion safety

Plain Backspace never deletes a block; only `Ctrl+Backspace` does.

**Why:** a single stray keystroke at a block boundary should not destroy structured input. Destruction requires an explicit modifier.

### Gutter positioning

Drag handles and dismiss buttons live **outside** the composer's focus-ring container.

**Why:** inside the ring they add visual clutter and steal hit-targets from text editing.

## Theme system

Design tokens live in `style.css`'s Tailwind 4 `@theme` block as semantic CSS variables (`bg`, `surface`, `border`, `text-*`), with `:root` for light and `.dark` overriding for dark. Fonts (Adwaita Sans, Iosevka) are bundled locally.

**Why semantic tokens + local fonts:** components reference intent (`surface`, `text-muted`), not raw colors, so theming is a variable swap rather than a component edit. Bundling fonts avoids a network dependency and FOUT on a desktop app that must work offline.
