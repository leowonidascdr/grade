#![forbid(unsafe_code)]

pub mod approval;
pub mod areas;
pub mod art;
pub mod authorization;
pub mod batch;
pub mod bindings;
pub mod catalog;
pub mod dimension_expr;
pub mod elements;
pub mod fidelity;
pub mod geometry;
pub mod grading;
pub mod import;
pub mod preflight;
pub mod project;
pub mod records;
pub mod roster;
pub mod sizing;

use std::num::{NonZeroU64, ParseIntError};

/// Parses an already selected quantity field as a positive integer (LIS-01).
///
/// # Errors
///
/// Returns an error if the field is not a positive integer representable as a `u64`.
pub fn parse_quantity(input: &str) -> Result<NonZeroU64, ParseIntError> {
    input.parse()
}
