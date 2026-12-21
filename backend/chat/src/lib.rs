//! Authoring chats of the Tracegate desktop: a person talks with Claude or with GitHub Copilot,
//! which read and change processes through the same public operations as REST and MCP.
//!
//! Isolated by design. The engine knows nothing of these chats; they run only the operations
//! of `ops::surface()` (never the workers' internal ones), each call as the source `chat`, and a
//! change waits for the person to allow it unless they let the chat make changes on its own for
//! this conversation. Each turn, the model is told what the person has on screen (`view`), read
//! with the same public operations. Without a provider (no sign-in, no Copilot CLI) the rest of
//! Tracegate works as before.

pub mod bridge;
pub mod claude;
pub mod copilot;
pub mod routes;
mod session;
pub mod tools;
pub mod view;

pub use session::{Backend, BoxFuture, ChatSession, Chats, Event, Provider, ProviderStatus, Turn};
pub use view::View;
