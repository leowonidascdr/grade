#![forbid(unsafe_code)]

pub mod authorization;
pub mod catalog;
pub mod project;
pub mod roster;

use std::num::{NonZeroU64, ParseIntError};

/// Parses an already selected quantity field as a positive integer (LIS-01).
///
/// # Errors
///
/// Returns an error if the field is not a positive integer representable as a `u64`.
pub fn parse_quantity(input: &str) -> Result<NonZeroU64, ParseIntError> {
    input.parse()
}
