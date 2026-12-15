//! Safe arithmetic parser for physical dimension expressions in millimeters.

use std::error::Error;
use std::fmt;

/// Maximum accepted input length in bytes.
pub const MAX_INPUT_LEN: usize = 256;

/// Maximum accepted parenthesis nesting depth.
pub const MAX_DEPTH: usize = 32;

/// Failure returned when parsing or evaluating a dimension expression.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExprError {
    /// Input was empty or contained only ASCII whitespace.
    EmptyInput,
    /// Input exceeded [`MAX_INPUT_LEN`] bytes.
    InputTooLong,
    /// Parenthesis nesting exceeded [`MAX_DEPTH`].
    DepthLimitExceeded,
    /// `current_mm` was non-finite, or non-positive when referenced by `X`/`Y`.
    InvalidCurrentValue,
    /// Expression contained invalid tokens, malformed numbers, or unexpected syntax.
    InvalidSyntax,
    /// Percentage was used outside relative addition or subtraction.
    InvalidPercentage,
    /// Operation combined incompatible units or produced a dimensionless result.
    IncompatibleUnits,
    /// Attempted to divide by zero.
    DivisionByZero,
    /// Intermediate or final calculation overflowed or became non-finite.
    NonFiniteResult,
    /// Final evaluated dimension was zero or negative.
    NonPositiveResult,
}

impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::EmptyInput => "dimension expression is empty",
            Self::InputTooLong => "dimension expression exceeds maximum length",
            Self::DepthLimitExceeded => "expression exceeds maximum nesting depth",
            Self::InvalidCurrentValue => "current dimension must be finite and positive",
            Self::InvalidSyntax => "invalid dimension expression syntax",
            Self::InvalidPercentage => "percentage is only valid in addition or subtraction",
            Self::IncompatibleUnits => "incompatible units in dimension expression",
            Self::DivisionByZero => "division by zero in dimension expression",
            Self::NonFiniteResult => "dimension expression produced a non-finite value",
            Self::NonPositiveResult => "expression must evaluate to a positive value",
        };
        f.write_str(message)
    }
}

impl Error for ExprError {}

/// Evaluates a physical dimension expression and returns the positive result in millimeters.
///
/// Supported syntax:
/// - Operators `+`, `-`, `*`, `/` with standard precedence, unary signs, and parentheses `(...)`
/// - Decimal numbers using `.` or `,` as decimal separator
/// - Units `mm` and `cm` (`1 cm = 10 mm`), bare numbers defaulting to `mm` or acting as scalars
/// - Current value placeholders `X`, `Y`, `Xmm`, `Ymm` (ASCII case-insensitive; caller validates
///   the target axis)
/// - Relative percentages in addition and subtraction (for example, `500mm + 20%` evaluates to
///   `600.0`)
///
/// `current_mm` must always be finite, and must be strictly positive whenever `X`, `Y`, `Xmm`, or
/// `Ymm` is referenced.
///
/// # Errors
///
/// Returns an [`ExprError`] if the input is empty or too long, exceeds [`MAX_DEPTH`], has invalid
/// syntax or incompatible units, divides by zero, overflows to a non-finite value, produces a
/// non-positive result, or uses an invalid `current_mm`.
pub fn evaluate(input: &str, current_mm: f64) -> Result<f64, ExprError> {
    if input.len() > MAX_INPUT_LEN {
        return Err(ExprError::InputTooLong);
    }
    if input.as_bytes().iter().all(u8::is_ascii_whitespace) {
        return Err(ExprError::EmptyInput);
    }
    if !current_mm.is_finite() {
        return Err(ExprError::InvalidCurrentValue);
    }

    let tokens = tokenize(input)?;
    let mut parser = Parser::new(&tokens, current_mm);
    let value = parser.parse_expr()?;
    if parser.peek().is_some() {
        return Err(ExprError::InvalidSyntax);
    }

    match value.kind {
        ValueKind::Length | ValueKind::Unitless => {
            if !value.amount.is_finite() {
                Err(ExprError::NonFiniteResult)
            } else if value.amount <= 0.0 {
                Err(ExprError::NonPositiveResult)
            } else {
                Ok(value.amount)
            }
        }
        ValueKind::Scalar => Err(ExprError::IncompatibleUnits),
        ValueKind::Percent => Err(ExprError::InvalidPercentage),
    }
}

#[derive(Clone, Copy)]
enum Token {
    Number(f64),
    CurrentAxis,
    CurrentAxisMm,
    Mm,
    Cm,
    Percent,
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ValueKind {
    Length,
    Unitless,
    Scalar,
    Percent,
}

#[derive(Clone, Copy)]
struct Value {
    amount: f64,
    kind: ValueKind,
}

impl Value {
    fn new(amount: f64, kind: ValueKind) -> Self {
        Self { amount, kind }
    }
}

fn tokenize(input: &str) -> Result<Vec<Token>, ExprError> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut pos = 0;

    while pos < bytes.len() {
        let byte = bytes[pos];
        if byte.is_ascii_whitespace() {
            pos += 1;
            continue;
        }

        match byte {
            b'+' => {
                tokens.push(Token::Plus);
                pos += 1;
            }
            b'-' => {
                tokens.push(Token::Minus);
                pos += 1;
            }
            b'*' => {
                tokens.push(Token::Star);
                pos += 1;
            }
            b'/' => {
                tokens.push(Token::Slash);
                pos += 1;
            }
            b'(' => {
                tokens.push(Token::LParen);
                pos += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                pos += 1;
            }
            b'%' => {
                tokens.push(Token::Percent);
                pos += 1;
            }
            b'0'..=b'9' | b'.' | b',' => {
                let value = parse_number(bytes, &mut pos)?;
                tokens.push(Token::Number(value));
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_alphabetic() {
                    pos += 1;
                }
                let word = &input[start..pos];
                tokens.push(match_word(word)?);
            }
            _ => return Err(ExprError::InvalidSyntax),
        }
    }

    Ok(tokens)
}

fn match_word(word: &str) -> Result<Token, ExprError> {
    if word.eq_ignore_ascii_case("mm") {
        Ok(Token::Mm)
    } else if word.eq_ignore_ascii_case("cm") {
        Ok(Token::Cm)
    } else if word.eq_ignore_ascii_case("x") || word.eq_ignore_ascii_case("y") {
        Ok(Token::CurrentAxis)
    } else if word.eq_ignore_ascii_case("xmm") || word.eq_ignore_ascii_case("ymm") {
        Ok(Token::CurrentAxisMm)
    } else {
        Err(ExprError::InvalidSyntax)
    }
}

fn parse_number(bytes: &[u8], pos: &mut usize) -> Result<f64, ExprError> {
    let mut normalized = String::new();
    let mut saw_int_digit = false;
    let mut saw_sep = false;
    let mut saw_frac_digit = false;

    while *pos < bytes.len() {
        let byte = bytes[*pos];
        match byte {
            b'0'..=b'9' => {
                if saw_sep {
                    saw_frac_digit = true;
                } else {
                    saw_int_digit = true;
                }
                normalized.push(char::from(byte));
                *pos += 1;
            }
            b'.' | b',' => {
                if saw_sep {
                    return Err(ExprError::InvalidSyntax);
                }
                saw_sep = true;
                if !saw_int_digit {
                    normalized.push('0');
                }
                normalized.push('.');
                *pos += 1;
            }
            _ => break,
        }
    }

    let valid = if saw_sep {
        saw_frac_digit
    } else {
        saw_int_digit
    };
    if !valid {
        return Err(ExprError::InvalidSyntax);
    }

    let value: f64 = normalized.parse().map_err(|_| ExprError::InvalidSyntax)?;
    ensure_finite(value)
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    depth: usize,
    current_mm: f64,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token], current_mm: f64) -> Self {
        Self {
            tokens,
            pos: 0,
            depth: 0,
            current_mm,
        }
    }

    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.pos).copied()
    }

    fn advance(&mut self) -> Option<Token> {
        let token = self.peek()?;
        self.pos += 1;
        Some(token)
    }

    fn parse_expr(&mut self) -> Result<Value, ExprError> {
        self.parse_additive()
    }

    fn parse_additive(&mut self) -> Result<Value, ExprError> {
        let mut lhs = self.parse_multiplicative()?;

        while let Some(token) = self.peek() {
            let add = match token {
                Token::Plus => true,
                Token::Minus => false,
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_multiplicative()?;
            lhs = apply_additive(lhs, rhs, add)?;
        }

        Ok(lhs)
    }

    fn parse_multiplicative(&mut self) -> Result<Value, ExprError> {
        let mut lhs = self.parse_unary()?;

        while let Some(token) = self.peek() {
            let is_mul = match token {
                Token::Star => true,
                Token::Slash => false,
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_unary()?;
            lhs = if is_mul {
                apply_mul(lhs, rhs)?
            } else {
                apply_div(lhs, rhs)?
            };
        }

        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Value, ExprError> {
        let mut negate = false;

        while let Some(token) = self.peek() {
            match token {
                Token::Plus => self.pos += 1,
                Token::Minus => {
                    self.pos += 1;
                    negate = !negate;
                }
                _ => break,
            }
        }

        let mut value = self.parse_primary()?;
        if negate {
            value.amount = ensure_finite(-value.amount)?;
        }
        Ok(value)
    }

    fn parse_primary(&mut self) -> Result<Value, ExprError> {
        match self.advance() {
            Some(Token::Number(amount)) => match self.peek() {
                Some(Token::Mm) => {
                    self.pos += 1;
                    Ok(Value::new(amount, ValueKind::Length))
                }
                Some(Token::Cm) => {
                    self.pos += 1;
                    let mm = ensure_finite(amount * 10.0)?;
                    Ok(Value::new(mm, ValueKind::Length))
                }
                Some(Token::Percent) => {
                    self.pos += 1;
                    Ok(Value::new(amount, ValueKind::Percent))
                }
                _ => Ok(Value::new(amount, ValueKind::Unitless)),
            },
            Some(Token::CurrentAxis) => {
                if matches!(self.peek(), Some(Token::Mm)) {
                    self.pos += 1;
                }
                self.current_value()
            }
            Some(Token::CurrentAxisMm) => self.current_value(),
            Some(Token::LParen) => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(ExprError::DepthLimitExceeded);
                }
                let inner = self.parse_expr()?;
                if !matches!(self.advance(), Some(Token::RParen)) {
                    return Err(ExprError::InvalidSyntax);
                }
                self.depth -= 1;
                Ok(inner)
            }
            _ => Err(ExprError::InvalidSyntax),
        }
    }

    fn current_value(&self) -> Result<Value, ExprError> {
        if !self.current_mm.is_finite() || self.current_mm <= 0.0 {
            return Err(ExprError::InvalidCurrentValue);
        }
        Ok(Value::new(self.current_mm, ValueKind::Length))
    }
}

fn ensure_finite(value: f64) -> Result<f64, ExprError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(ExprError::NonFiniteResult)
    }
}

fn apply_percent_delta(base: f64, percent: f64, add: bool) -> Result<f64, ExprError> {
    let product = base * percent;
    let delta = if product.is_finite() {
        product / 100.0
    } else {
        base * (percent / 100.0)
    };
    let result = if add { base + delta } else { base - delta };
    ensure_finite(result)
}

fn apply_additive(lhs: Value, rhs: Value, add: bool) -> Result<Value, ExprError> {
    use ValueKind::{Length, Percent, Scalar, Unitless};

    let kind = match (lhs.kind, rhs.kind) {
        (Percent, _) => return Err(ExprError::InvalidPercentage),
        (_, Percent) => {
            let amount = apply_percent_delta(lhs.amount, rhs.amount, add)?;
            return Ok(Value::new(amount, lhs.kind));
        }
        (Length, Length | Unitless) | (Unitless, Length) => Length,
        (Unitless, Unitless) => Unitless,
        (Scalar, Scalar | Unitless) | (Unitless, Scalar) => Scalar,
        (Length, Scalar) | (Scalar, Length) => return Err(ExprError::IncompatibleUnits),
    };

    let raw = if add {
        lhs.amount + rhs.amount
    } else {
        lhs.amount - rhs.amount
    };
    let amount = ensure_finite(raw)?;
    Ok(Value::new(amount, kind))
}

fn apply_mul(lhs: Value, rhs: Value) -> Result<Value, ExprError> {
    use ValueKind::{Length, Percent, Scalar, Unitless};

    let kind = match (lhs.kind, rhs.kind) {
        (Percent, _) | (_, Percent) => return Err(ExprError::InvalidPercentage),
        (Length, Length) => return Err(ExprError::IncompatibleUnits),
        (Length, Unitless | Scalar) | (Unitless | Scalar, Length) => Length,
        (Unitless, Unitless) => Unitless,
        (Scalar, Scalar | Unitless) | (Unitless, Scalar) => Scalar,
    };

    let amount = ensure_finite(lhs.amount * rhs.amount)?;
    Ok(Value::new(amount, kind))
}

fn apply_div(lhs: Value, rhs: Value) -> Result<Value, ExprError> {
    use ValueKind::{Length, Percent, Scalar, Unitless};

    let kind = match (lhs.kind, rhs.kind) {
        (Percent, _) | (_, Percent) => return Err(ExprError::InvalidPercentage),
        (Unitless | Scalar, Length) => return Err(ExprError::IncompatibleUnits),
        (Length, Unitless | Scalar) => Length,
        (Length, Length) => Scalar,
        (Unitless, Unitless) => Unitless,
        (Scalar, Scalar | Unitless) | (Unitless, Scalar) => Scalar,
    };

    if rhs.amount == 0.0 {
        return Err(ExprError::DivisionByZero);
    }

    let amount = ensure_finite(lhs.amount / rhs.amount)?;
    Ok(Value::new(amount, kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_ok(input: &str, current_mm: f64, expected: f64) {
        let actual = evaluate(input, current_mm).expect("ok");
        let diff = (actual - expected).abs();
        assert!(diff <= 1e-9, "{input}: {actual} != {expected}");
    }

    fn assert_err(input: &str, current_mm: f64, expected: ExprError) {
        assert_eq!(evaluate(input, current_mm).unwrap_err(), expected);
    }

    #[test]
    fn parses_numbers_decimals_and_units() {
        assert_ok("500", 100.0, 500.0);
        assert_ok("500mm", 100.0, 500.0);
        assert_ok("500 mm", 100.0, 500.0);
        assert_ok("500MM", 100.0, 500.0);
        assert_ok("50cm", 100.0, 500.0);
        assert_ok("50 cm", 100.0, 500.0);
        assert_ok("50CM", 100.0, 500.0);
        assert_ok("12.5mm", 100.0, 12.5);
        assert_ok("12,5mm", 100.0, 12.5);
        assert_ok("2,5cm", 100.0, 25.0);
        assert_ok(".5cm", 100.0, 5.0);
        assert_ok(",5cm", 100.0, 5.0);
        assert_ok("10cm + 20mm", 100.0, 120.0);
        assert_ok("  50cm + 10  ", 100.0, 510.0);
    }

    #[test]
    fn resolves_current_axis_placeholders() {
        assert_ok("X", 420.0, 420.0);
        assert_ok("Y", 420.0, 420.0);
        assert_ok("x", 420.0, 420.0);
        assert_ok("y", 420.0, 420.0);
        assert_ok("Xmm", 420.0, 420.0);
        assert_ok("Ymm", 420.0, 420.0);
        assert_ok("xmm", 420.0, 420.0);
        assert_ok("ymm", 420.0, 420.0);
        assert_ok("X mm", 420.0, 420.0);
        assert_ok("Y mm", 420.0, 420.0);
        assert_ok("X + 20mm", 500.0, 520.0);
        assert_ok("Y - 2cm", 500.0, 480.0);
        assert_ok("Xmm * 1,5", 400.0, 600.0);
        assert_ok("Ymm / 2", 400.0, 200.0);
        assert_ok("X + Y", 250.0, 500.0);
    }

    #[test]
    fn respects_precedence_associativity_parentheses_and_unary_signs() {
        assert_ok("100mm + 50mm * 2", 100.0, 200.0);
        assert_ok("(100mm + 50mm) * 2", 100.0, 300.0);
        assert_ok("500mm - 100mm / 2", 100.0, 450.0);
        assert_ok("100mm - 20mm - 10mm", 100.0, 70.0);
        assert_ok("100mm / 2 / 5", 100.0, 10.0);
        assert_ok("100mm / 2 * 5", 100.0, 250.0);
        assert_ok("((10cm + 20mm) * 2 - 40mm) / 4", 100.0, 50.0);
        assert_ok("+500mm", 100.0, 500.0);
        assert_ok("-10mm + 50mm", 100.0, 40.0);
        assert_ok("-(10mm - 50mm)", 100.0, 40.0);
        assert_ok("500mm + -20mm", 100.0, 480.0);
        assert_ok("--500mm", 100.0, 500.0);
    }

    #[test]
    fn evaluates_relative_percentages_in_addition_and_subtraction() {
        assert_ok("500mm + 20%", 100.0, 600.0);
        assert_ok("500mm - 20%", 100.0, 400.0);
        assert_ok("50cm + 20%", 100.0, 600.0);
        assert_ok("50cm - 10%", 100.0, 450.0);
        assert_ok("500 + 20%", 100.0, 600.0);
        assert_ok("100 + 10%", 100.0, 110.0);
        assert_ok("X + 12,5%", 400.0, 450.0);
        assert_ok("500mm + 20% + 10%", 100.0, 660.0);
        assert_ok("500mm + 20% - 20%", 100.0, 480.0);
        assert_ok("500mm + 0%", 100.0, 500.0);
        assert_ok("500mm + (-20%)", 100.0, 400.0);
        assert_ok("500mm * (1 + 20%)", 100.0, 600.0);
        assert_ok("500mm + 20%", 0.0, 600.0);
    }

    #[test]
    fn evaluates_scalar_factors_and_ratios() {
        assert_ok("500mm * 2", 100.0, 1000.0);
        assert_ok("2 * 500mm", 100.0, 1000.0);
        assert_ok("50cm * 1,5", 100.0, 750.0);
        assert_ok("500mm / 2", 100.0, 250.0);
        assert_ok("500mm * (1 + 0,5)", 100.0, 750.0);
        assert_ok("(X / 500mm) * 200mm", 750.0, 300.0);
        assert_ok("((X / 500mm) + 0.5) * 200mm", 750.0, 400.0);
    }

    #[test]
    fn rejects_invalid_percentage_positions() {
        assert_err("20%", 100.0, ExprError::InvalidPercentage);
        assert_err("20% + 500mm", 100.0, ExprError::InvalidPercentage);
        assert_err("20% + 10%", 100.0, ExprError::InvalidPercentage);
        assert_err("500mm * 20%", 100.0, ExprError::InvalidPercentage);
        assert_err("500mm / 20%", 100.0, ExprError::InvalidPercentage);
        assert_err("500mm + 20% * 2", 100.0, ExprError::InvalidPercentage);
        assert_err("500mm + 2 * 20%", 100.0, ExprError::InvalidPercentage);
    }

    #[test]
    fn rejects_incompatible_unit_operations() {
        assert_err("10mm * 20mm", 100.0, ExprError::IncompatibleUnits);
        assert_err("50cm * 2cm", 100.0, ExprError::IncompatibleUnits);
        assert_err("X * Y", 100.0, ExprError::IncompatibleUnits);
        assert_err("10 / 5mm", 100.0, ExprError::IncompatibleUnits);
        assert_err("100mm / 50mm", 100.0, ExprError::IncompatibleUnits);
        let ratio_add = "(100mm / 50mm) + 10mm";
        assert_err(ratio_add, 100.0, ExprError::IncompatibleUnits);
    }

    #[test]
    fn rejects_division_by_zero() {
        assert_err("500mm / 0", 100.0, ExprError::DivisionByZero);
        assert_err("500mm / 0.0", 100.0, ExprError::DivisionByZero);
        assert_err("500mm / -0", 100.0, ExprError::DivisionByZero);
        assert_err("500mm / (10 - 10)", 100.0, ExprError::DivisionByZero);
        assert_err("500mm / 0mm", 100.0, ExprError::DivisionByZero);
    }

    #[test]
    fn rejects_non_positive_results() {
        assert_err("0", 100.0, ExprError::NonPositiveResult);
        assert_err("0mm", 100.0, ExprError::NonPositiveResult);
        assert_err("-10mm", 100.0, ExprError::NonPositiveResult);
        assert_err("50mm - 50mm", 100.0, ExprError::NonPositiveResult);
        assert_err("10mm - 20mm", 100.0, ExprError::NonPositiveResult);
        assert_err("500mm - 100%", 100.0, ExprError::NonPositiveResult);
        assert_err("500mm - 120%", 100.0, ExprError::NonPositiveResult);
    }

    #[test]
    fn rejects_non_finite_results_and_invalid_current_values() {
        assert_err("X * 2", f64::MAX, ExprError::NonFiniteResult);
        assert_err("X + X", f64::MAX, ExprError::NonFiniteResult);
        let overflow_div = "100mm / ((X / 1mm) * (X / 1mm)) + 5mm";
        assert_err(overflow_div, 1e200, ExprError::NonFiniteResult);

        let inf = f64::INFINITY;
        let neg_inf = f64::NEG_INFINITY;
        assert_err("X", 0.0, ExprError::InvalidCurrentValue);
        assert_err("X", -10.0, ExprError::InvalidCurrentValue);
        assert_err("X", f64::NAN, ExprError::InvalidCurrentValue);
        assert_err("X", inf, ExprError::InvalidCurrentValue);
        assert_err("500mm", f64::NAN, ExprError::InvalidCurrentValue);
        assert_err("500mm", neg_inf, ExprError::InvalidCurrentValue);
    }

    #[test]
    fn rejects_empty_and_invalid_syntax() {
        assert_err("", 100.0, ExprError::EmptyInput);
        assert_err("   \t\n  ", 100.0, ExprError::EmptyInput);

        assert_err(".", 100.0, ExprError::InvalidSyntax);
        assert_err(",", 100.0, ExprError::InvalidSyntax);
        assert_err("5.", 100.0, ExprError::InvalidSyntax);
        assert_err("5,", 100.0, ExprError::InvalidSyntax);
        assert_err("1.2.3", 100.0, ExprError::InvalidSyntax);
        assert_err("1,2.3", 100.0, ExprError::InvalidSyntax);
        assert_err("1.2,3", 100.0, ExprError::InvalidSyntax);
        assert_err("1e5", 100.0, ExprError::InvalidSyntax);
        assert_err("mm", 100.0, ExprError::InvalidSyntax);
        assert_err("cm", 100.0, ExprError::InvalidSyntax);
        assert_err("10px", 100.0, ExprError::InvalidSyntax);
        assert_err("10in", 100.0, ExprError::InvalidSyntax);
        assert_err("10mmm", 100.0, ExprError::InvalidSyntax);
        assert_err("Xcm", 100.0, ExprError::InvalidSyntax);
        assert_err("X cm", 100.0, ExprError::InvalidSyntax);
        assert_err("Xmm mm", 100.0, ExprError::InvalidSyntax);
        assert_err("X%", 100.0, ExprError::InvalidSyntax);
        assert_err("500mm%", 100.0, ExprError::InvalidSyntax);
        assert_err("500%mm", 100.0, ExprError::InvalidSyntax);
        assert_err("NaN", 100.0, ExprError::InvalidSyntax);
        assert_err("inf", 100.0, ExprError::InvalidSyntax);
        assert_err("()", 100.0, ExprError::InvalidSyntax);
        assert_err("(500mm", 100.0, ExprError::InvalidSyntax);
        assert_err("500mm)", 100.0, ExprError::InvalidSyntax);
        assert_err(")500mm(", 100.0, ExprError::InvalidSyntax);
        assert_err("500mm 200mm", 100.0, ExprError::InvalidSyntax);
        assert_err("2X", 100.0, ExprError::InvalidSyntax);
        assert_err("2(500mm)", 100.0, ExprError::InvalidSyntax);
        assert_err("500mm +", 100.0, ExprError::InvalidSyntax);
        assert_err("* 500mm", 100.0, ExprError::InvalidSyntax);
        assert_err("500mm * * 2", 100.0, ExprError::InvalidSyntax);
        assert_err("500mm + 10°", 100.0, ExprError::InvalidSyntax);
        assert_err("\u{00A0}", 100.0, ExprError::InvalidSyntax);
    }

    #[test]
    fn enforces_length_and_depth_limits() {
        let pad_exact = " ".repeat(MAX_INPUT_LEN - 5);
        let exact_len = format!("{pad_exact}500mm");
        assert_eq!(exact_len.len(), MAX_INPUT_LEN);
        assert_ok(&exact_len, 100.0, 500.0);

        let too_long = format!(" {exact_len}");
        assert_eq!(too_long.len(), MAX_INPUT_LEN + 1);
        assert_err(&too_long, 100.0, ExprError::InputTooLong);

        let open = "(".repeat(MAX_DEPTH);
        let close = ")".repeat(MAX_DEPTH);
        let exact_depth = format!("{open}500mm{close}");
        assert_ok(&exact_depth, 100.0, 500.0);

        let too_deep = format!("({exact_depth})");
        assert_err(&too_deep, 100.0, ExprError::DepthLimitExceeded);

        let siblings = ["(1)"; 40].join("+");
        assert_ok(&siblings, 100.0, 40.0);
    }

    #[test]
    fn error_type_implements_expected_traits() {
        fn check_debug_copy_eq<T: fmt::Debug + Copy + Eq>() {}
        fn check_clone_partial_eq<T: Clone + PartialEq>() {}
        fn check_error<T: Error>() {}

        check_debug_copy_eq::<ExprError>();
        check_clone_partial_eq::<ExprError>();
        check_error::<ExprError>();

        let err = ExprError::DivisionByZero;
        assert_eq!(err, ExprError::DivisionByZero);
        assert!(!format!("{err:?}").is_empty());
        assert!(!err.to_string().is_empty());
    }
}
