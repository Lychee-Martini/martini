pub mod awake;
pub mod cli;
pub mod clipboard;
pub mod converter;
pub mod erase;
pub mod error;
pub mod preset;
pub mod watcher;

pub use awake::AwakeGuard;
pub use converter::batch::{BatchConvertOptions, BatchResult, TaskResult, batch_convert};
pub use converter::{
    ConversionResult, ConvertOptions, Format, FormatCapability, OutputFileMetadata,
    all_capabilities, convert,
};
pub use error::MartiniError;
pub use preset::Preset;
