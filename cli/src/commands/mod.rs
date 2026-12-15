//! One module per verb group; each exposes `run(&VaultContext, ..)`.

pub mod audit;
pub mod completion;
pub mod folder;
pub mod generate;
pub mod item;
pub mod service;
pub mod status;
pub mod sync;
pub mod vault;
