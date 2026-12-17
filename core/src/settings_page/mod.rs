//! What the first-run guide and the settings page need from a shell, except the
//! window itself: the page's files, the messages between the page and the shell, the handling of
//! those messages, and the text of `MEMORY.md`. Windows and macOS show the same pages.

pub mod assets;
pub mod backend;
pub mod ipc;
pub mod memory_text;
