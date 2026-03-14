use crate::llm::types::ProviderEvent;

/// Dedicated event bus for provider communication.
///
/// Same broadcast pattern as `EventBus` but scoped to provider traffic.
/// Conversation actors emit `BlocksReady`/`Interrupt`, provider actors
/// emit `Stream`/`StreamError`. Any subscriber can react.
pub struct ProviderBus {
    broadcast: tokio::sync::broadcast::Sender<ProviderEvent>,
}

impl ProviderBus {
    pub fn new() -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(512);
        Self { broadcast: tx }
    }

    pub fn send(&self, event: ProviderEvent) {
        let _ = self.broadcast.send(event);
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<ProviderEvent> {
        self.broadcast.subscribe()
    }
}
