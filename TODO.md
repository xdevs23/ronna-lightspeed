# Provider Bus Refactor

Decouple providers from the turn system. No procedural calls, no imperative stream consumption. Just events through channels.

## Steps

- [ ] 1. **Add types** — `ProviderRequest` in `llm/types.rs`, `ProviderChannel` in `llm/provider_module.rs`
- [ ] 2. **Add `bind()` to `ProviderModule` trait** — with `todo!()` default so it compiles before all impls exist
- [ ] 3. **Add `bind_streaming` helper** — free function in `provider_module.rs` that wraps a stream factory into a `ProviderChannel` with select!-based interrupt support
- [ ] 4. **Implement `bind()` for Anthropic** — uses `bind_streaming` with Anthropic-specific factory
- [ ] 5. **Implement `bind()` for OpenAI** — uses `bind_streaming` with OpenAI factory
- [ ] 6. **Implement `bind()` for OpenRouter** — uses `bind_streaming` with OpenRouter factory
- [ ] 7. **Implement `bind()` for Claude Code** — custom impl bridging to its actor registry
- [ ] 8. **Extract `build_stream_context()`** — pulls context-building logic out of `run_chat_stream_inner` into a standalone async fn
- [ ] 9. **Create `run_ingestion()` function** — reads from provider event rx, persists blocks, emits bus events. Replaces the 200-line while-let loop in `run_chat_stream_inner`
- [ ] 10. **Add `stop_reason` to `BusEvent::StreamDone`** — so consumers know why the provider stopped without needing TurnFinished
- [ ] 11. **The swap** — rewrite `ConversationActor` to hold `ProviderChannel`, scheduler sends `BlocksAvailable`, ingestion runs as sibling task. Remove `run_chat_stream_inner` and old `schedule_turns`
- [ ] 12. **Update TitleActor** — react to `StreamDone { stop_reason: Some(EndTurn) }` instead of `TurnFinished { Complete }`
- [ ] 13. **Remove dead code** — `TurnOutcome`, `TurnFinished`, `TurnRequested` from `BusEvent`. Remove `interrupt()` / `supports_interrupt()` from `ProviderModule`. Keep `stream()` for title derivation (one-shot use).
- [ ] 14. **Update frontend** — any TS references to `turn_finished`, `turn_requested` events
- [ ] 15. **Compile + smoke test**
