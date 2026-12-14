//! Python's text for values that printed generated code formats like an f-string does.

/// The text of Python's `str(v)` for a float: shortest round-trip digits, always a decimal
/// point or an exponent (`2.0`, `1e+16`, `1e-05`), and `inf`, `-inf`, `nan`.
pub fn py_float(v: f64) -> String {
    if v.is_nan() {
        return "nan".to_owned();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    // `{:e}` gives the shortest round-trip digits: "-1.25e-7", "1e16", "0e0".
    let exp_form = format!("{:e}", v.abs());
    let (mantissa, exponent) = exp_form.split_once('e').expect("`{:e}` writes an exponent");
    let digits = mantissa.replace('.', "");
    let exponent: i32 = exponent.parse().expect("`{:e}` writes an integer exponent");
    let point = exponent + 1; // digits before the decimal point
    let sign = if v.is_sign_negative() { "-" } else { "" };
    let text = if !(-4 < point && point <= 16) {
        let mantissa = match digits.split_at(1) {
            (first, "") => first.to_owned(),
            (first, rest) => format!("{first}.{rest}"),
        };
        let exp_sign = if exponent < 0 { '-' } else { '+' };
        format!("{mantissa}e{exp_sign}{:02}", exponent.abs())
    } else if point <= 0 {
        format!("0.{}{digits}", "0".repeat(point.unsigned_abs() as usize))
    } else if (point as usize) < digits.len() {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{whole}.{fraction}")
    } else {
        format!("{digits}{}.0", "0".repeat(point as usize - digits.len()))
    };
    format!("{sign}{text}")
}

#[cfg(test)]
mod tests {
    use super::py_float;

    #[test]
    fn prints_like_python() {
        assert_eq!(py_float(2.0), "2.0");
        assert_eq!(py_float(2.5), "2.5");
        assert_eq!(py_float(1e16), "1e+16");
        assert_eq!(py_float(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(py_float(-0.0), "-0.0");
        assert_eq!(py_float(f64::INFINITY), "inf");
        assert_eq!(py_float(f64::NEG_INFINITY), "-inf");
        assert_eq!(py_float(f64::NAN), "nan");
    }

    #[test]
    fn switches_to_an_exponent_where_python_does() {
        assert_eq!(py_float(1e15), "1000000000000000.0");
        assert_eq!(py_float(1.5e16), "1.5e+16");
        assert_eq!(py_float(0.0001), "0.0001");
        assert_eq!(py_float(0.00001), "1e-05");
        assert_eq!(py_float(-1.25e-7), "-1.25e-07");
        assert_eq!(py_float(1e100), "1e+100");
        assert_eq!(py_float(123.456), "123.456");
        assert_eq!(py_float(f64::MAX), "1.7976931348623157e+308");
        assert_eq!(py_float(5e-324), "5e-324");
    }
}
