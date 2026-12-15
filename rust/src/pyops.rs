//! Python's semantics for the operators where Rust's differ.

/// Python's `//` and `%`: the quotient is floored and the remainder takes the divisor's sign.
pub trait PyDivMod: Copy {
    /// Python's `a // b`: the quotient rounded towards negative infinity.
    fn py_floordiv(self, rhs: Self) -> Self;
    /// Python's `a % b`: the remainder with the divisor's sign.
    fn py_mod(self, rhs: Self) -> Self;
}

/// Python's `a // b`.
pub fn py_floordiv<T: PyDivMod>(a: T, b: T) -> T {
    a.py_floordiv(b)
}

/// Python's `a % b`.
pub fn py_mod<T: PyDivMod>(a: T, b: T) -> T {
    a.py_mod(b)
}

/// Python's `str.strip()` with no argument.
pub fn py_strip(s: &str) -> &str {
    // Python's whitespace is Unicode White_Space plus the separators U+001C..U+001F.
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

macro_rules! int_div_mod {
    ($($t:ty),*) => {$(
        impl PyDivMod for $t {
            fn py_floordiv(self, rhs: $t) -> $t {
                let q = self / rhs;
                if self % rhs != 0 && ((self < 0) != (rhs < 0)) { q - 1 } else { q }
            }

            fn py_mod(self, rhs: $t) -> $t {
                let r = self % rhs;
                if r != 0 && ((r < 0) != (rhs < 0)) { r + rhs } else { r }
            }
        }
    )*};
}

int_div_mod!(i16, i32, i64);

/// CPython's `float_divmod` and `float_rem`, panicking where Python raises ZeroDivisionError.
impl PyDivMod for f64 {
    fn py_floordiv(self, rhs: f64) -> f64 {
        assert!(rhs != 0.0, "float floor division by zero");
        let rem = self % rhs;
        let mut div = (self - rem) / rhs;
        if rem != 0.0 && ((rhs < 0.0) != (rem < 0.0)) {
            div -= 1.0;
        }
        if div == 0.0 {
            return 0.0_f64.copysign(self / rhs);
        }
        let floor = div.floor();
        if div - floor > 0.5 {
            floor + 1.0
        } else {
            floor
        }
    }

    fn py_mod(self, rhs: f64) -> f64 {
        assert!(rhs != 0.0, "float modulo by zero");
        let rem = self % rhs;
        if rem == 0.0 {
            0.0_f64.copysign(rhs)
        } else if (rhs < 0.0) != (rem < 0.0) {
            rem + rhs
        } else {
            rem
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_floor() {
        assert_eq!(py_floordiv(7, 2), 3);
        assert_eq!(py_floordiv(-7, 2), -4);
        assert_eq!(py_floordiv(7, -2), -4);
        assert_eq!(py_floordiv(-7, -2), 3);
        assert_eq!(py_floordiv(6i64, -3), -2);
        assert_eq!(py_mod(7, 2), 1);
        assert_eq!(py_mod(-7, 2), 1);
        assert_eq!(py_mod(7, -2), -1);
        assert_eq!(py_mod(-7, -2), -1);
        assert_eq!(py_mod(6i16, -3), 0);
    }

    #[test]
    #[should_panic]
    fn integer_division_by_zero_panics() {
        py_floordiv(1, std::hint::black_box(0));
    }

    #[test]
    fn floats_follow_cpython() {
        assert_eq!(py_floordiv(1.0, 0.1), 9.0);
        assert_eq!(py_floordiv(7.0, -2.0), -4.0);
        assert_eq!(py_floordiv(-7.5, 2.0), -4.0);
        assert_eq!(py_mod(7.0, -2.0), -1.0);
        assert_eq!(py_mod(-7.5, 2.0), 0.5);
        assert_eq!(py_mod(1.0, 0.1), 0.09999999999999995);
        assert!(py_mod(-0.0, 2.0).is_sign_positive());
        assert!(py_mod(0.0, -2.0).is_sign_negative());
        assert!(py_floordiv(-0.0, 2.0).is_sign_negative());
        assert!(py_floordiv(f64::INFINITY, 1.0).is_nan());
    }

    #[test]
    #[should_panic(expected = "float floor division by zero")]
    fn float_floor_division_by_zero_panics_like_python_raises() {
        py_floordiv(1.0, 0.0);
    }

    #[test]
    #[should_panic(expected = "float modulo by zero")]
    fn float_modulo_by_zero_panics_like_python_raises() {
        py_mod(1.0, 0.0);
    }

    #[test]
    fn strip_removes_what_python_calls_whitespace() {
        assert_eq!(py_strip("\u{1c}\u{1f} a b\t\u{3000}\u{85}"), "a b");
        assert_eq!(py_strip("\u{200b}a"), "\u{200b}a");
    }
}
