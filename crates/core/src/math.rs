//! Đọc một tập con LaTeX. Bất cứ lỗi nào cũng trả lại quyền vẽ nguyên văn.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Text(String),
    Row(Vec<Expr>),
    Frac(Box<Expr>, Box<Expr>),
    Root(Box<Expr>),
    Script(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    Over(&'static str, Box<Expr>),
    Wrap(char, Box<Expr>, char),
    Matrix(Vec<Vec<Expr>>),
}

pub fn parse(s: &str) -> Option<Expr> {
    if s.len() > 4096 || s.trim().is_empty() {
        return None;
    }
    let mut p = Parser {
        s: s.trim(),
        left: 512,
    };
    let e = p.row(0)?;
    p.s.is_empty().then_some(e)
}
struct Parser<'a> {
    s: &'a str,
    left: usize,
}
impl Parser<'_> {
    fn eat(&mut self, prefix: &str) -> bool {
        if let Some(rest) = self.s.strip_prefix(prefix) {
            self.s = rest;
            true
        } else {
            false
        }
    }
    fn pop(&mut self) -> Option<char> {
        let c = self.s.chars().next()?;
        self.s = &self.s[c.len_utf8()..];
        Some(c)
    }
    fn row(&mut self, d: u8) -> Option<Expr> {
        let mut v = vec![];
        loop {
            self.s = self.s.trim_start();
            if self.s.is_empty()
                || self.s.starts_with(['}', '&'])
                || [r"\right", r"\\", r"\end"]
                    .iter()
                    .any(|t| self.s.starts_with(t))
            {
                break;
            }
            let base = self.atom(d)?;
            let (mut up, mut down) = (None, None);
            loop {
                self.s = self.s.trim_start();
                let to = if self.eat("^") {
                    &mut up
                } else if self.eat("_") {
                    &mut down
                } else {
                    break;
                };
                if to.replace(Box::new(self.atom(d + 1)?)).is_some() {
                    return None;
                }
            }
            if up.is_some() || down.is_some() {
                v.push(Expr::Script(Box::new(base), up, down))
            } else if let Expr::Text(b) = &base
                && let Some(Expr::Text(a)) = v.last_mut()
            {
                a.push_str(b)
            } else {
                v.push(base)
            }
        }
        (!v.is_empty()).then_some(Expr::Row(v))
    }
    fn atom(&mut self, d: u8) -> Option<Expr> {
        if d >= 24 {
            return None;
        }
        self.left = self.left.checked_sub(1)?;
        self.s = self.s.trim_start();
        match self.pop()? {
            '{' => {
                let inner = self.row(d + 1)?;
                self.eat("}").then_some(inner)
            }
            '}' | '_' | '^' | '&' => None,
            '\\' => {
                let start = self.s;
                while self.s.starts_with(|c: char| c.is_ascii_alphabetic()) {
                    self.pop()?;
                }
                let cmd = &start[..start.len() - self.s.len()];
                let arg = |p: &mut Self| p.atom(d + 1).map(Box::new);
                Some(match cmd {
                    "frac" | "dfrac" | "tfrac" => Expr::Frac(arg(self)?, arg(self)?),
                    "sqrt" => Expr::Root(arg(self)?),
                    "bar" | "overline" => Expr::Over("¯", arg(self)?),
                    "hat" | "widehat" => Expr::Over("ˆ", arg(self)?),
                    "vec" => Expr::Over("→", arg(self)?),
                    "dot" => Expr::Over("˙", arg(self)?),
                    "ddot" => Expr::Over("¨", arg(self)?),
                    "tilde" => Expr::Over("˜", arg(self)?),
                    "left" => {
                        let l = self.delim()?;
                        let body = self.row(d + 1)?;
                        if !self.eat(r"\right") {
                            return None;
                        }
                        Expr::Wrap(l, Box::new(body), self.delim()?)
                    }
                    "begin" => {
                        let kind = ["matrix", "pmatrix", "bmatrix", "vmatrix"]
                            .into_iter()
                            .find(|k| self.eat(&format!("{{{k}}}")))?;
                        let mut rows = vec![];
                        loop {
                            let mut cols = vec![self.row(d + 1)?];
                            while self.eat("&") {
                                if cols.len() >= 12 {
                                    return None;
                                }
                                cols.push(self.row(d + 1)?);
                            }
                            if rows.len() >= 12
                                || rows
                                    .first()
                                    .is_some_and(|r: &Vec<Expr>| r.len() != cols.len())
                            {
                                return None;
                            }
                            rows.push(cols);
                            if !self.eat(r"\\") {
                                break;
                            }
                        }
                        if !self.eat(&format!("\\end{{{kind}}}")) {
                            return None;
                        }
                        let mat = Box::new(Expr::Matrix(rows));
                        match kind {
                            "pmatrix" => Expr::Wrap('(', mat, ')'),
                            "bmatrix" => Expr::Wrap('[', mat, ']'),
                            "vmatrix" => Expr::Wrap('|', mat, '|'),
                            _ => *mat,
                        }
                    }
                    "" => {
                        let c = self.pop()?;
                        Expr::Text(match c {
                            ',' | ';' | ' ' => " ".into(),
                            '{' | '}' | '%' | '$' | '_' => c.to_string(),
                            _ => return None,
                        })
                    }
                    _ => Expr::Text(symbol(cmd)?.into()),
                })
            }
            c => Some(Expr::Text(c.to_string())),
        }
    }
    fn delim(&mut self) -> Option<char> {
        self.s = self.s.trim_start();
        self.eat("\\");
        let c = self.pop()?;
        "()[]{}|".contains(c).then_some(c)
    }
}
fn symbol(cmd: &str) -> Option<&'static str> {
    const KEYS: &str = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega Gamma Delta Theta Lambda Xi Pi Sigma Upsilon Phi Psi Omega sum prod int infty to le ge neq approx cdot times pm div partial nabla in notin subset cup cap forall exists rightarrow leftarrow Rightarrow ldots lim sin cos tan log ln exp max min varepsilon varphi leq geq";
    const VALUES: &str = "α β γ δ ε ζ η θ ι κ λ μ ν ξ ο π ρ σ τ υ φ χ ψ ω Γ Δ Θ Λ Ξ Π Σ Υ Φ Ψ Ω ∑ ∏ ∫ ∞ → ≤ ≥ ≠ ≈ · × ± ÷ ∂ ∇ ∈ ∉ ⊂ ∪ ∩ ∀ ∃ → ← ⇒ … lim sin cos tan log ln exp max min ϵ ϕ ≤ ≥";
    KEYS.split_whitespace()
        .zip(VALUES.split_whitespace())
        .find_map(|(k, v)| (k == cmd).then_some(v))
}

#[test]
fn formulas() {
    for i in 0..100 {
        assert!(parse(&format!(r"\frac{{x_{i}^2}}{{\sqrt{{α}}}}")).is_some());
        assert!(parse(&format!(r"{{\unknown{i}")).is_none());
    }
    for bad in [
        "{".repeat(1000),
        "{".repeat(1000) + &"}".repeat(1000),
        "x".repeat(5000),
        r"\sqrt".repeat(1000),
    ] {
        assert!(parse(&bad).is_none());
    }
    for good in [
        r"\sum_{i=0}^n i",
        r"\int_0^1 x\,dx",
        r"\lim_{x\to 0}\hat{x}",
        r"\left(\frac{\pi}{2}\right)",
        r"\begin{pmatrix}1&2\\3&4\end{pmatrix}",
    ] {
        assert!(parse(good).is_some(), "{good}");
    }
}
