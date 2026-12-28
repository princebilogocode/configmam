//! Moteur d'IA locale pour PC ordinaires. Voir CSTUDIO.md.

pub mod compact;
pub mod delta;
pub mod ear;
pub mod gemm;
pub mod gguf;
mod layers;
#[cfg(target_os = "windows")]
pub mod os;
#[cfg(target_os = "macos")]
#[path = "os_mac.rs"]
pub mod os;
pub mod pool;
pub mod quant;
pub mod sha;
pub mod tern;
pub mod tokenizer;
pub mod tune;
#[cfg(target_os = "windows")]
pub mod vram;
#[cfg(target_os = "macos")]
#[path = "vram_mac.rs"]
pub mod vram;
pub mod experts;
pub mod math;
pub mod model;
pub mod prepare;
pub mod session;
pub mod chat;
pub mod http;
pub mod server;
