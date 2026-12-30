//! Moteur d'IA locale pour PC ordinaires. Voir CSTUDIO.md.

pub mod compact;
mod conv;
pub mod delta;
pub mod ear;
pub mod film;
pub mod gemm;
pub mod gguf;
#[cfg(target_arch = "aarch64")]
pub mod neon;
mod layers;
#[cfg(target_os = "windows")]
pub mod os;
#[cfg(not(target_os = "windows"))]
#[path = "os_unix.rs"]
pub mod os;
pub mod paint;
pub mod places;
pub mod pool;
pub mod quant;
pub mod reader;
pub mod sha;
pub mod sing;
pub mod small;
pub mod speak;
pub mod timbre;
pub mod tern;
pub mod tokenizer;
pub mod tune;
#[cfg(target_os = "windows")]
pub mod vram;
#[cfg(not(target_os = "windows"))]
#[path = "vram_unie.rs"]
pub mod vram;
pub mod experts;
pub mod math;
pub mod model;
pub mod prepare;
pub mod session;
pub mod chat;
pub mod http;
pub mod script;
pub mod server;
