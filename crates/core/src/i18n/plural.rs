//! Evaluates the C expression in a catalog's `Plural-Forms` header.

/// Which of the plural forms fits `n`. A broken expression chooses the first.
pub(super) fn form(expression: &str, n: u64) -> usize {
    let mut parser = Parser {
        rest: expression,
        n,
    };
    usize::try_from(parser.choice()).unwrap_or_default()
}

struct Parser<'a> {
    rest: &'a str,
    n: u64,
}

impl Parser<'_> {
    fn take(&mut self, symbol: &str) -> bool {
        self.rest = self.rest.trim_start();
        let found = self.rest.strip_prefix(symbol);
        if let Some(rest) = found {
            self.rest = rest;
        }
        found.is_some()
    }

    fn choice(&mut self) -> u64 {
        let condition = self.binary(0);
        if !self.take("?") {
            return condition;
        }
        let yes = self.choice();
        self.take(":");
        let no = self.choice();
        if condition == 0 { no } else { yes }
    }

    /// Operators from the weakest to the strongest binding.
    fn binary(&mut self, level: usize) -> u64 {
        const LEVELS: [&[&str]; 5] = [
            &["||"],
            &["&&"],
            &["==", "!="],
            &["<=", ">=", "<", ">"],
            &["%"],
        ];
        let Some(symbols) = LEVELS.get(level) else {
            return self.value();
        };
        let mut left = self.binary(level + 1);
        while let Some(symbol) = symbols.iter().find(|symbol| self.take(symbol)) {
            let right = self.binary(level + 1);
            left = match *symbol {
                "||" => u64::from(left != 0 || right != 0),
                "&&" => u64::from(left != 0 && right != 0),
                "==" => u64::from(left == right),
                "!=" => u64::from(left != right),
                "<=" => u64::from(left <= right),
                ">=" => u64::from(left >= right),
                "<" => u64::from(left < right),
                ">" => u64::from(left > right),
                _ => left.checked_rem(right).unwrap_or_default(),
            };
        }
        left
    }

    fn value(&mut self) -> u64 {
        if self.take("(") {
            let value = self.choice();
            self.take(")");
            return value;
        }
        if self.take("!") {
            return u64::from(self.value() == 0);
        }
        if self.take("n") {
            return self.n;
        }
        let digits = self
            .rest
            .find(|letter: char| !letter.is_ascii_digit())
            .unwrap_or(self.rest.len());
        let (number, rest) = self.rest.split_at(digits);
        self.rest = rest;
        number.parse().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::form;

    #[test]
    fn plural_rules_of_real_languages() {
        let forms = |rule: &str, numbers: &[u64]| -> Vec<usize> {
            numbers.iter().map(|n| form(rule, *n)).collect()
        };
        assert_eq!(forms("(n != 1)", &[0, 1, 2]), [1, 0, 1]);
        assert_eq!(forms("n > 1", &[0, 1, 2]), [0, 0, 1]);
        assert_eq!(forms("0", &[0, 1, 2]), [0, 0, 0]);
        let polish = "(n==1 ? 0 : n%10>=2 && n%10<=4 && (n%100<10 || n%100>=20) ? 1 : 2)";
        assert_eq!(
            forms(polish, &[1, 2, 5, 12, 22, 25, 101]),
            [0, 1, 2, 2, 1, 2, 2]
        );
        assert_eq!(form("nonsense", 4), 4);
        assert_eq!(form("", 4), 0);
    }
}
