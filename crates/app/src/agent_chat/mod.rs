//! CONTRACT: `AgentChatPane` is created once per repository tab by
//! `RepoView::new` and shown in the agent split in place of the terminal
//! when Chat is picked (`ToggleAgentChat`, ⌘⇧J).
//!
//! Chat with a coding agent through the Agent Client Protocol (ACP,
//! JSON-RPC over stdio, <https://agentclientprotocol.com>):
//!
//! * [`acp`]: the messages and the [`acp::Transcript`] built from them
//!   (pure, unit-tested).
//! * [`client`]: the agent process, started through the login shell in the
//!   worktree.
//! * [`pane`]: the chat view: rows, plan, permissions, the message box.
//!
//! Agents come from `chat_agents` in `terminal.json`, seeded with the ACP
//! registry's agents (`terminal::CHAT_PRESETS`: Claude Code and Codex
//! through their adapters on npx, Gemini CLI's `--acp`, and the rest). Fuji offers
//! the agent no file system or terminal of its own: the agent edits the
//! worktree directly and the live diff beside the chat shows the edits.

pub mod acp;
pub(crate) mod client;
mod pane;

pub use pane::{AgentChatPane, ChatEvent};
