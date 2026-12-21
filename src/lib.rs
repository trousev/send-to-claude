//! Core library for send-to-claude: config, paths, screenshot capture, image
//! operations, prompt/template expansion and launching.
//!
//! The X11 GUI lives in the binary crate and builds on these modules.

pub mod ai;
pub mod config;
pub mod hotkey;
pub mod image;
pub mod paths;
pub mod screenshot;
pub mod template;
pub mod timeutil;
pub mod update;
