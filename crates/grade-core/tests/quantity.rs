use grade_core::parse_quantity;

#[test]
fn lis_01_accepts_a_positive_integer_quantity() {
    assert_eq!(parse_quantity("3").map(|quantity| quantity.get()), Ok(3));
}

#[test]
fn lis_01_rejects_zero() {
    assert!(parse_quantity("0").is_err());
}

#[test]
fn lis_01_rejects_invalid_input_without_defaulting_or_rounding() {
    for input in ["", "-1", "1.5", "three"] {
        assert!(parse_quantity(input).is_err(), "accepted {input:?}");
    }
}
