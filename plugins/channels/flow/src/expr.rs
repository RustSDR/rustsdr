//! Parameter expressions: plain arithmetic on numbers and variables, written as in Python
//! (`samp_rate / 4`, `2**10`, `-(a + b) % 7`, `10 // 3`), for variables and GNU Radio .grc files.

/// Evaluates `s`; `var` gives a variable's value by name. `pi` and `math.pi` are known.
pub fn eval(s: &str, var: &dyn Fn(&str) -> Option<f64>) -> Result<f64, String> {
    let mut p = Parser { s: s.as_bytes(), i: 0, var };
    let v = p.sum()?;
    p.space();
    match p.s.get(p.i) {
        None => Ok(v),
        Some(_) => Err(format!("cannot read \"{s}\" from \"{}\"", &s[p.i..])),
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    var: &'a dyn Fn(&str) -> Option<f64>,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }

    /// Takes `op` if it comes next (and is not the start of a longer operator in `not`).
    fn eat(&mut self, op: &str, not: &str) -> bool {
        self.space();
        let rest = &self.s[self.i..];
        if rest.starts_with(op.as_bytes()) && !(!not.is_empty() && rest.starts_with(not.as_bytes())) {
            self.i += op.len();
            return true;
        }
        false
    }

    fn sum(&mut self) -> Result<f64, String> {
        let mut v = self.product()?;
        loop {
            if self.eat("+", "") {
                v += self.product()?;
            } else if self.eat("-", "") {
                v -= self.product()?;
            } else {
                return Ok(v);
            }
        }
    }

    fn product(&mut self) -> Result<f64, String> {
        let mut v = self.unary()?;
        loop {
            if self.eat("//", "") {
                v = (v / self.unary()?).floor();
            } else if self.eat("*", "**") {
                v *= self.unary()?;
            } else if self.eat("/", "") {
                v /= self.unary()?;
            } else if self.eat("%", "") {
                // Python's modulo takes the divisor's sign.
                let d = self.unary()?;
                v = v - d * (v / d).floor();
            } else {
                return Ok(v);
            }
        }
    }

    /// Unary minus binds looser than `**`, as in Python: -2**2 is -4.
    fn unary(&mut self) -> Result<f64, String> {
        if self.eat("-", "") {
            return Ok(-self.unary()?);
        }
        if self.eat("+", "") {
            return self.unary();
        }
        let base = self.atom()?;
        if self.eat("**", "") {
            return Ok(base.powf(self.unary()?));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Result<f64, String> {
        self.space();
        if self.eat("(", "") {
            let v = self.sum()?;
            return if self.eat(")", "") { Ok(v) } else { Err("a \")\" is missing".into()) };
        }
        let start = self.i;
        let at = |i: usize| self.s.get(i).copied().unwrap_or(0);
        match at(start) {
            c if c.is_ascii_digit() || c == b'.' => {
                if at(start) == b'0' && matches!(at(start + 1), b'x' | b'X') {
                    let mut end = start + 2;
                    while at(end).is_ascii_hexdigit() {
                        end += 1;
                    }
                    self.i = end;
                    let hex = std::str::from_utf8(&self.s[start + 2..end]).unwrap_or_default();
                    return u64::from_str_radix(hex, 16).map(|v| v as f64).map_err(|_| "a hex number has no digits".into());
                }
                let mut end = start;
                while at(end).is_ascii_digit() || at(end) == b'.' || (matches!(at(end), b'e' | b'E') && end > start) || (matches!(at(end), b'+' | b'-') && matches!(at(end - 1), b'e' | b'E')) {
                    end += 1;
                }
                self.i = end;
                let t = std::str::from_utf8(&self.s[start..end]).unwrap_or_default();
                t.parse().map_err(|_| format!("\"{t}\" is not a number"))
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let mut end = start;
                while at(end).is_ascii_alphanumeric() || at(end) == b'_' || at(end) == b'.' {
                    end += 1;
                }
                self.i = end;
                let name = std::str::from_utf8(&self.s[start..end]).unwrap_or_default();
                match name {
                    "pi" | "math.pi" => Ok(std::f64::consts::PI),
                    _ => (self.var)(name).ok_or_else(|| format!("\"{name}\" is not a variable")),
                }
            }
            _ => Err("a number or a variable is missing".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::eval;

    #[test]
    fn arithmetic_and_variables() {
        let var = |n: &str| (n == "samp_rate").then_some(48_000.0);
        let e = |s: &str| eval(s, &var);
        assert_eq!(e("samp_rate / 4"), Ok(12_000.0));
        assert_eq!(e("1 + 2 * 3"), Ok(7.0));
        assert_eq!(e("(1 + 2) * 3"), Ok(9.0));
        assert_eq!(e("2**10"), Ok(1024.0));
        assert_eq!(e("-2**2"), Ok(-4.0));
        assert_eq!(e("2**-1"), Ok(0.5));
        assert_eq!(e("10 // 3"), Ok(3.0));
        assert_eq!(e("-7 % 3"), Ok(2.0));
        assert_eq!(e("1.5e3 + 0x10"), Ok(1516.0));
        assert_eq!(e("2 * pi"), Ok(std::f64::consts::TAU));
        assert!(e("samp_rate +").is_err());
        assert!(e("cutoff * 2").unwrap_err().contains("cutoff"));
        assert!(e("(1 + 2").is_err());
        assert!(e("firdes.low_pass(1, 2)").is_err());
    }
}
