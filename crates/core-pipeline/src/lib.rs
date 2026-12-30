//! core-pipeline — Pure Rust PDF → EPUB conversion engine.
//!
//! This crate is fully decoupled from the GUI so it can be unit-tested and
//! driven from CLI tools or benchmarks.

pub mod classifier;
pub mod debug_pages;
pub mod epub_writer;
pub mod error;
pub mod image_encode;
pub mod layout_bridge;
pub mod layout_engine;
pub mod model;
pub mod model_mgr;
pub mod ocr_adapter;
pub mod ocr_engine;
pub mod pdf_loader;
pub mod pipeline;
pub mod text_extract;
