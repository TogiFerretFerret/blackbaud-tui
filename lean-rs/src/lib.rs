//! High-performance Serde-compatible LEAN (LLM-Efficient Adaptive Notation) library.

pub mod de;
pub mod error;
pub mod ser;
pub mod util;
pub mod value;

pub use de::{from_str, Deserializer};
pub use error::{Error, Result};
pub use ser::{to_string, to_vec, Serializer};
pub use value::LeanValue;
