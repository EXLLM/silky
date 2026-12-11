//! 回复里的数学公式（`$…$`、`$$…$$`，以及 `\(…\)`、`\[…\]`）：界面的文字系统只排一行行的字，
//! 没有分式上下叠、根号盖顶这种排版。这里把 LaTeX 换成读得懂的 Unicode 文字：希腊字母、运算符、
//! 上下标（²、₀，没有对应字形的写成 ^(…)、_(…)）、√、ℝ，分式写成 a/b。认不出的命令留下名字，不留反斜杠

/// 一段 LaTeX 换成 Unicode 文字
pub(crate) fn to_unicode(src: &str) -> String {
    let toks = tokenize(src);
    let close = bracket_pairs(&toks);
    let mut p = Parser { toks: &toks, at: 0, end: toks.len(), close, depth: 0 };
    // 多出来的 `}` 只结束它那一段：后面的照常接着写，不整段丢掉
    let mut out = String::new();
    while p.at < p.end {
        out.push_str(&p.seq(None));
    }
    tidy(&out)
}

/// 嵌套最多这么深（大括号套大括号、带参数的命令连着写）：再深的部分照原文平铺，不再往下递归。
/// 公式是模型写的、不可信：一长串 `{` 或 `\vec\vec…` 每层都要递归一次，几万层就把栈撑爆
const MAX_DEPTH: usize = 48;

/// 每个 `[` 配上的 `]`：同一层大括号里它后面的第一个（LaTeX 的可选参数也是这样配，不数方括号的嵌套）。
/// 一遍扫完；可选参数照它截出来解析，不必先解析下去、找不到 `]` 再退回来（连着写的 `\sqrt[` 那样退，要指数级的时间）
fn bracket_pairs(toks: &[Tok]) -> Vec<Option<usize>> {
    let mut out = vec![None; toks.len()];
    // 每层大括号里还没配上的 `[`
    let mut open: Vec<Vec<usize>> = vec![Vec::new()];
    for (i, t) in toks.iter().enumerate() {
        match t {
            Tok::Open => open.push(Vec::new()),
            Tok::Close if open.len() > 1 => {
                open.pop();
            }
            Tok::Ch('[') => open.last_mut().expect("至少一层").push(i),
            Tok::Ch(']') => {
                for j in open.last_mut().expect("至少一层").drain(..) {
                    out[j] = Some(i);
                }
            }
            _ => {}
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    /// `\name`（字母命令）或 `\x`（单个符号）
    Cmd(String),
    Open,
    Close,
    Sup,
    Sub,
    Ch(char),
}

fn tokenize(src: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut it = src.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                let mut name = String::new();
                while let Some(&n) = it.peek().filter(|n| n.is_ascii_alphabetic()) {
                    name.push(n);
                    it.next();
                }
                if name.is_empty() {
                    if let Some(n) = it.next() {
                        name.push(n);
                    }
                }
                out.push(Tok::Cmd(name));
            }
            '{' => out.push(Tok::Open),
            '}' => out.push(Tok::Close),
            '^' => out.push(Tok::Sup),
            '_' => out.push(Tok::Sub),
            c => out.push(Tok::Ch(c)),
        }
    }
    out
}

struct Parser<'a> {
    toks: &'a [Tok],
    at: usize,
    /// 读到这里为止（可选参数只解析到它的 `]`）
    end: usize,
    /// 见 bracket_pairs
    close: Vec<Option<usize>>,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn tok(&self, i: usize) -> Option<&'a Tok> {
        if i < self.end { self.toks.get(i) } else { None }
    }

    /// 读到 `}`（或结尾）为止的一串。太深时照原文平铺
    fn seq(&mut self, stop_at: Option<&str>) -> String {
        if self.depth >= MAX_DEPTH {
            return self.flat(true);
        }
        self.depth += 1;
        let out = self.seq_at(stop_at);
        self.depth -= 1;
        out
    }

    /// 太深时不再解析：原样写出记号（命令只留名字），group 为真时读到配对的 `}` 为止，否则只读一个记号（连同它的大括号）
    fn flat(&mut self, group: bool) -> String {
        let mut out = String::new();
        let mut level = 0usize;
        while let Some(t) = self.tok(self.at) {
            self.at += 1;
            match t {
                Tok::Open => level += 1,
                Tok::Close if level == 0 => break,
                Tok::Close => level -= 1,
                Tok::Sup => out.push('^'),
                Tok::Sub => out.push('_'),
                Tok::Ch(c) => out.push(*c),
                Tok::Cmd(c) => out.push_str(c),
            }
            if !group && level == 0 {
                break;
            }
        }
        out
    }

    fn seq_at(&mut self, stop_at: Option<&str>) -> String {
        let mut out = String::new();
        while let Some(t) = self.tok(self.at) {
            match t {
                Tok::Close => {
                    self.at += 1;
                    return out;
                }
                Tok::Cmd(c) if stop_at == Some(c.as_str()) => return out,
                Tok::Sup | Tok::Sub => {
                    let sup = *t == Tok::Sup;
                    self.at += 1;
                    let arg = self.arg();
                    out.push_str(&script(&arg, sup));
                }
                _ => {
                    let a = self.atom();
                    out.push_str(&a);
                }
            }
        }
        out
    }

    /// 一个参数：`{…}` 或单个记号
    fn arg(&mut self) -> String {
        match self.tok(self.at) {
            Some(Tok::Open) => {
                self.at += 1;
                self.seq(None)
            }
            Some(_) => self.atom(),
            None => String::new(),
        }
    }

    /// 可选参数 `[…]`（\sqrt[n]）：只解析到配对的 `]`（见 bracket_pairs），没有配对的不算可选参数
    fn optional(&mut self) -> Option<String> {
        if self.tok(self.at) != Some(&Tok::Ch('[')) {
            return None;
        }
        let close = self.close[self.at].filter(|&c| c < self.end)?;
        self.at += 1;
        let outer = std::mem::replace(&mut self.end, close);
        let mut out = String::new();
        while self.at < close {
            out.push_str(&self.seq(None));
        }
        self.end = outer;
        self.at = close + 1;
        Some(out)
    }

    /// 一个记号（命令连同它的参数）。太深时照原文平铺
    fn atom(&mut self) -> String {
        if self.depth >= MAX_DEPTH {
            return self.flat(false);
        }
        self.depth += 1;
        let out = self.atom_at();
        self.depth -= 1;
        out
    }

    fn atom_at(&mut self) -> String {
        let Some(t) = self.tok(self.at).cloned() else { return String::new();
        };
        self.at += 1;
        match t {
            Tok::Open => self.seq(None),
            Tok::Close | Tok::Sup | Tok::Sub => String::new(),
            Tok::Ch('-') => "−".to_owned(),
            Tok::Ch('\'') => "′".to_owned(),
            Tok::Ch('~') => " ".to_owned(),
            Tok::Ch('&') => "  ".to_owned(),
            Tok::Ch(c) => c.to_string(),
            Tok::Cmd(c) => self.command(&c),
        }
    }

    fn command(&mut self, c: &str) -> String {
        if let Some(s) = symbol(c) {
            // 函数名两边先放一个记号，tidy 按左右是不是字母决定换成空格还是去掉
            if s.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') && s.trim() == s && s.len() > 1 {
                return format!("{GLUE}{s}{GLUE}");
            }
            return s.to_owned();
        }
        match c {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let (a, b) = (self.arg(), self.arg());
                format!("{}/{}", wrap(&a), wrap(&b))
            }
            "binom" | "dbinom" | "tbinom" => {
                let (n, k) = (self.arg(), self.arg());
                format!("C({n}, {k})")
            }
            "sqrt" => {
                let n = self.optional();
                let x = self.arg();
                let root = match n.as_deref().map(str::trim) {
                    Some("3") => "∛".to_owned(),
                    Some("4") => "∜".to_owned(),
                    Some(n) if !n.is_empty() => format!("{}√", script(n, true)),
                    _ => "√".to_owned(),
                };
                format!("{root}{}", wrap(&x))
            }
            "mathbb" => self.arg().chars().map(double_struck).collect(),
            "mathrm" | "text" | "textrm" | "textbf" | "textit" | "mathbf" | "mathit" | "mathsf" | "mathtt" | "boldsymbol" | "bm" | "operatorname" | "mbox" | "mathcal" | "mathscr" | "mathfrak" | "emph" => self.arg(),
            "vec" | "overrightarrow" => accent(&self.arg(), '\u{20D7}'),
            "hat" | "widehat" => accent(&self.arg(), '\u{0302}'),
            "bar" | "overline" => accent(&self.arg(), '\u{0304}'),
            "tilde" | "widetilde" => accent(&self.arg(), '\u{0303}'),
            "dot" => accent(&self.arg(), '\u{0307}'),
            "ddot" => accent(&self.arg(), '\u{0308}'),
            "underline" => accent(&self.arg(), '\u{0332}'),
            "begin" => {
                let env = self.arg();
                if env.starts_with("cases") { "{ ".to_owned() } else { String::new() }
            }
            "end" => {
                self.arg();
                String::new()
            }
            // 尺寸与定界符修饰：只是让括号变大，字照常写
            "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" | "middle" | "displaystyle" | "textstyle" | "limits" | "nolimits" | "nonumber" | "notag" => String::new(),
            "label" | "tag" | "color" | "hspace" | "vspace" => {
                self.arg();
                String::new()
            }
            "\\" => "; ".to_owned(),
            other => other.to_owned(),
        }
    }
}

/// 不止一个字的分子、分母、根号下加括号
fn wrap(s: &str) -> String {
    let s = s.trim();
    let simple = s.chars().count() <= 1 || s.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '√' | '′'));
    if simple { s.to_owned() } else { format!("({s})") }
}

/// 在最后一个字上加组合附加符号（v⃗、x̂）
fn accent(s: &str, mark: char) -> String {
    let mut out = s.trim().to_owned();
    if !out.is_empty() {
        out.push(mark);
    }
    out
}

/// 上标、下标：每个字都有对应字形时换成 ²、₀；否则写成 ^x、^(…)
fn script(s: &str, sup: bool) -> String {
    // 上下标里的空白在 LaTeX 里本来就不占位（\beta k 是一个下标）
    let s: String = s.split_whitespace().collect();
    let s = s.as_str();
    if s.is_empty() {
        return String::new();
    }
    let map = if sup { superscript } else { subscript };
    if let Some(out) = s.chars().map(map).collect::<Option<String>>() {
        return out;
    }
    let mark = if sup { '^' } else { '_' };
    if s.chars().count() == 1 { format!("{mark}{s}") } else { format!("{mark}({s})") }
}

fn superscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰', '1' => '¹', '2' => '²', '3' => '³', '4' => '⁴', '5' => '⁵', '6' => '⁶', '7' => '⁷', '8' => '⁸', '9' => '⁹',
        '+' => '⁺', '-' | '−' => '⁻', '=' => '⁼', '(' => '⁽', ')' => '⁾',
        'a' => 'ᵃ', 'b' => 'ᵇ', 'c' => 'ᶜ', 'd' => 'ᵈ', 'e' => 'ᵉ', 'f' => 'ᶠ', 'g' => 'ᵍ', 'h' => 'ʰ', 'i' => 'ⁱ', 'j' => 'ʲ',
        'k' => 'ᵏ', 'l' => 'ˡ', 'm' => 'ᵐ', 'n' => 'ⁿ', 'o' => 'ᵒ', 'p' => 'ᵖ', 'r' => 'ʳ', 's' => 'ˢ', 't' => 'ᵗ', 'u' => 'ᵘ',
        'v' => 'ᵛ', 'w' => 'ʷ', 'x' => 'ˣ', 'y' => 'ʸ', 'z' => 'ᶻ',
        'A' => 'ᴬ', 'B' => 'ᴮ', 'D' => 'ᴰ', 'E' => 'ᴱ', 'G' => 'ᴳ', 'H' => 'ᴴ', 'I' => 'ᴵ', 'J' => 'ᴶ', 'K' => 'ᴷ', 'L' => 'ᴸ',
        'M' => 'ᴹ', 'N' => 'ᴺ', 'O' => 'ᴼ', 'P' => 'ᴾ', 'R' => 'ᴿ', 'T' => 'ᵀ', 'U' => 'ᵁ', 'V' => 'ⱽ', 'W' => 'ᵂ',
        'α' => 'ᵅ', 'β' => 'ᵝ', 'γ' => 'ᵞ', 'δ' => 'ᵟ', 'θ' => 'ᶿ', 'φ' => 'ᵠ', 'χ' => 'ᵡ',
        '′' | '″' | '∗' | '*' | '†' | '∘' | '°' => c,
        ' ' => ' ',
        _ => return None,
    })
}

fn subscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀', '1' => '₁', '2' => '₂', '3' => '₃', '4' => '₄', '5' => '₅', '6' => '₆', '7' => '₇', '8' => '₈', '9' => '₉',
        '+' => '₊', '-' | '−' => '₋', '=' => '₌', '(' => '₍', ')' => '₎',
        'a' => 'ₐ', 'e' => 'ₑ', 'h' => 'ₕ', 'i' => 'ᵢ', 'j' => 'ⱼ', 'k' => 'ₖ', 'l' => 'ₗ', 'm' => 'ₘ', 'n' => 'ₙ', 'o' => 'ₒ',
        'p' => 'ₚ', 'r' => 'ᵣ', 's' => 'ₛ', 't' => 'ₜ', 'u' => 'ᵤ', 'v' => 'ᵥ', 'x' => 'ₓ',
        'β' => 'ᵦ', 'γ' => 'ᵧ', 'ρ' => 'ᵨ', 'φ' => 'ᵩ', 'χ' => 'ᵪ',
        ' ' => ' ',
        _ => return None,
    })
}

fn double_struck(c: char) -> char {
    match c {
        'C' => 'ℂ', 'H' => 'ℍ', 'N' => 'ℕ', 'P' => 'ℙ', 'Q' => 'ℚ', 'R' => 'ℝ', 'Z' => 'ℤ',
        'A'..='Z' => char::from_u32(0x1D538 + (c as u32 - 'A' as u32)).unwrap_or(c),
        '0'..='9' => char::from_u32(0x1D7D8 + (c as u32 - '0' as u32)).unwrap_or(c),
        _ => c,
    }
}

/// 单个符号命令
fn symbol(c: &str) -> Option<&'static str> {
    Some(match c {
        "alpha" => "α", "beta" => "β", "gamma" => "γ", "delta" => "δ", "epsilon" => "ϵ", "varepsilon" => "ε", "zeta" => "ζ",
        "eta" => "η", "theta" => "θ", "vartheta" => "ϑ", "iota" => "ι", "kappa" => "κ", "lambda" => "λ", "mu" => "μ", "nu" => "ν",
        "xi" => "ξ", "pi" => "π", "varpi" => "ϖ", "rho" => "ρ", "varrho" => "ϱ", "sigma" => "σ", "varsigma" => "ς", "tau" => "τ",
        "upsilon" => "υ", "phi" => "ϕ", "varphi" => "φ", "chi" => "χ", "psi" => "ψ", "omega" => "ω",
        "Gamma" => "Γ", "Delta" => "Δ", "Theta" => "Θ", "Lambda" => "Λ", "Xi" => "Ξ", "Pi" => "Π", "Sigma" => "Σ",
        "Upsilon" => "Υ", "Phi" => "Φ", "Psi" => "Ψ", "Omega" => "Ω",
        "times" => "×", "cdot" => "·", "div" => "÷", "pm" => "±", "mp" => "∓", "ast" => "∗", "star" => "⋆", "circ" => "∘",
        "bullet" => "•", "oplus" => "⊕", "otimes" => "⊗", "odot" => "⊙",
        "leq" | "le" | "leqslant" => "≤", "geq" | "ge" | "geqslant" => "≥", "neq" | "ne" => "≠", "approx" => "≈",
        "equiv" => "≡", "sim" => "∼", "simeq" => "≃", "cong" => "≅", "propto" => "∝", "ll" => "≪", "gg" => "≫",
        "lt" => "<", "gt" => ">", "coloneqq" => "≔", "doteq" => "≐",
        "infty" => "∞", "partial" => "∂", "nabla" => "∇", "sum" => "∑", "prod" => "∏", "coprod" => "∐", "int" => "∫",
        "iint" => "∬", "iiint" => "∭", "oint" => "∮",
        "to" | "rightarrow" => "→", "leftarrow" | "gets" => "←", "Rightarrow" | "implies" => "⇒", "Leftarrow" => "⇐",
        "leftrightarrow" => "↔", "Leftrightarrow" | "iff" => "⇔", "mapsto" => "↦", "longrightarrow" => "⟶",
        "Longrightarrow" => "⟹", "uparrow" => "↑", "downarrow" => "↓", "rightleftharpoons" => "⇌",
        "in" => "∈", "notin" => "∉", "ni" => "∋", "subset" => "⊂", "subseteq" => "⊆", "supset" => "⊃", "supseteq" => "⊇",
        "cup" => "∪", "cap" => "∩", "setminus" => "∖", "emptyset" | "varnothing" => "∅", "forall" => "∀", "exists" => "∃",
        "nexists" => "∄", "neg" | "lnot" => "¬", "land" | "wedge" => "∧", "lor" | "vee" => "∨",
        "angle" => "∠", "perp" => "⊥", "parallel" => "∥", "triangle" => "△", "therefore" => "∴", "because" => "∵",
        "cdots" => "⋯", "ldots" | "dots" | "dotsc" | "dotsb" => "…", "vdots" => "⋮", "ddots" => "⋱",
        "prime" => "′", "hbar" => "ℏ", "ell" => "ℓ", "Re" => "ℜ", "Im" => "ℑ", "aleph" => "ℵ", "degree" => "°",
        "langle" => "⟨", "rangle" => "⟩", "lfloor" => "⌊", "rfloor" => "⌋", "lceil" => "⌈", "rceil" => "⌉",
        "|" | "Vert" => "‖", "vert" | "mid" => "|", "top" => "⊤", "bot" => "⊥",
        "quad" => "  ", "qquad" => "    ", "," | ";" | ":" | ">" | " " => " ", "!" => "",
        "{" | "lbrace" => "{", "}" | "rbrace" => "}", "%" => "%", "$" => "$", "&" => "&", "_" => "_", "#" => "#",
        "backslash" => "\\",
        "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "arcsin" | "arccos" | "arctan" | "sinh" | "cosh" | "tanh" | "log"
        | "ln" | "lg" | "exp" | "max" | "min" | "det" | "gcd" | "sup" | "inf" | "arg" | "deg" | "dim" | "ker" | "lim"
        | "limsup" | "liminf" | "Pr" | "hom" => return Some(function_name(c)),
        "mod" | "bmod" => " mod ",
        "pmod" => " mod ",
        _ => return None,
    })
}

/// 函数名原样写出（\sin → sin）
fn function_name(c: &str) -> &'static str {
    match c {
        "sin" => "sin", "cos" => "cos", "tan" => "tan", "cot" => "cot", "sec" => "sec", "csc" => "csc",
        "arcsin" => "arcsin", "arccos" => "arccos", "arctan" => "arctan", "sinh" => "sinh", "cosh" => "cosh",
        "tanh" => "tanh", "log" => "log", "ln" => "ln", "lg" => "lg", "exp" => "exp", "max" => "max", "min" => "min",
        "det" => "det", "gcd" => "gcd", "sup" => "sup", "inf" => "inf", "arg" => "arg", "deg" => "deg", "dim" => "dim",
        "ker" => "ker", "lim" => "lim", "limsup" => "lim sup", "liminf" => "lim inf", "Pr" => "Pr", _ => "hom",
    }
}

/// 函数名与左右挨着的字母之间的记号（见 command）
const GLUE: char = '\u{1}';

/// 函数名紧挨着字母时补一个空格（A\cos、\sin\theta 写成 “Acos”“sinθ” 读不出来），连续的空白并成一个
fn tidy(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric() || matches!(c, '′' | ')' | '}' | ']'));
    let mut out = String::with_capacity(s.len());
    for (i, &c) in chars.iter().enumerate() {
        let c = if c == GLUE {
            let next = chars[i + 1..].iter().find(|c| **c != GLUE);
            let before = out.chars().last();
            let left = word(before.as_ref()) && chars.get(i + 1).is_some_and(|n| n.is_ascii_alphabetic());
            let right = i > 0 && chars[i - 1].is_ascii_alphabetic() && next.is_some_and(|n| n.is_alphabetic() || n.is_ascii_digit());
            if !(left || right) {
                continue;
            }
            ' '
        } else {
            c
        };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
    }
    out.trim_end().to_owned()
}

/// 把 `\(…\)`、`\[…\]` 换成 `$…$`、`$$…$$`（Markdown 解析器只认美元符号）。代码块、行内代码里的不动，
/// 只换成对出现的：落单的 `\[` 多半是转义的方括号
pub(crate) fn normalize_delims(src: &str) -> std::borrow::Cow<'_, str> {
    if !src.contains("\\(") && !src.contains("\\[") {
        return src.into();
    }
    let mut out = String::with_capacity(src.len());
    let mut fence: Option<(char, usize)> = None;
    // 跨行的 \[ … \] 要成对：先找出所有不在代码里的位置，再配对
    let mut text = String::new();
    let flush = |text: &mut String, out: &mut String| {
        out.push_str(&pair_delims(text));
        text.clear();
    };
    for line in src.split_inclusive('\n') {
        let body = line.trim_start_matches(' ');
        let indent = line.len() - body.len();
        let marker = body.chars().next().filter(|c| *c == '`' || *c == '~');
        let run = marker.map_or(0, |m| body.chars().take_while(|c| *c == m).count());
        match fence {
            Some((m, n)) => {
                out.push_str(line);
                if indent <= 3 && marker == Some(m) && run >= n && body[run * m.len_utf8()..].trim().is_empty() {
                    fence = None;
                }
            }
            None if indent <= 3 && run >= 3 => {
                flush(&mut text, &mut out);
                out.push_str(line);
                fence = marker.map(|m| (m, run));
            }
            None => text.push_str(line),
        }
    }
    flush(&mut text, &mut out);
    out.into()
}

/// 代码块以外的一段：跳过行内代码，成对的 \( \) 与 \[ \] 换成美元符号
fn pair_delims(s: &str) -> String {
    let b = s.as_bytes();
    // 各种长度的反引号串（前后都不再是反引号的一整段）的起点，按位置排好：行内代码找收尾时按长度查，
    // 不用每个找不到收尾的反引号都往后扫到底（正文是模型写的，长短不一的落单反引号多了就是平方级）
    let mut runs: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    let mut j = 0;
    while j < b.len() {
        if b[j] == b'`' {
            let n = b[j..].iter().take_while(|c| **c == b'`').count();
            runs.entry(n).or_default().push(j);
            j += n;
        } else {
            j += 1;
        }
    }
    // 不在行内代码里的分隔符的位置与种类
    let mut marks: Vec<(usize, u8)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'`' {
            let n = b[i..].iter().take_while(|c| **c == b'`').count();
            // 收尾是它后面第一段一样长的反引号串
            let close = runs.get(&n).and_then(|v| v.get(v.partition_point(|&at| at < i + n)).copied());
            i = close.map_or(i + n, |j| j + n);
            continue;
        }
        if b[i] == b'\\' && i + 1 < b.len() {
            if matches!(b[i + 1], b'(' | b')' | b'[' | b']') {
                marks.push((i, b[i + 1]));
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    // 每个位置之后最近的 \) 与 \]：配对时直接查，落单的 \( 不必各自往后扫一遍
    let mut next = vec![[None::<usize>; 2]; marks.len()];
    let mut seen = [None; 2];
    for k in (0..marks.len()).rev() {
        next[k] = seen;
        match marks[k].1 {
            b')' => seen[0] = Some(k),
            b']' => seen[1] = Some(k),
            _ => {}
        }
    }
    let mut swap: Vec<(usize, &str)> = Vec::new();
    let mut k = 0;
    while k < marks.len() {
        let (at, open) = marks[k];
        let kind = match open {
            b'(' => 0,
            b'[' => 1,
            _ => {
                k += 1;
                continue;
            }
        };
        if let Some(j) = next[k][kind] {
            let d = if open == b'(' { "$" } else { "$$" };
            swap.push((at, d));
            swap.push((marks[j].0, d));
            k = j + 1;
        } else {
            k += 1;
        }
    }
    if swap.is_empty() {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    for (at, d) in swap {
        out.push_str(&s[last..at]);
        out.push_str(d);
        last = at + 2;
    }
    out.push_str(&s[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_formulas_read_as_text() {
        assert_eq!(to_unicode(r"y'' + \omega^2 y = 0"), "y′′ + ω² y = 0");
        assert_eq!(to_unicode(r"y = A\cos(\omega t) + B\sin(\omega t)"), "y = A cos(ω t) + B sin(ω t)");
        assert_eq!(to_unicode(r"\sin\theta + \log_2 n"), "sin θ + log₂ n");
        assert_eq!(to_unicode(r"x^2 y'' + x y' + (x^2 - \nu^2)y = 0"), "x² y′′ + x y′ + (x² − ν²)y = 0");
        assert_eq!(to_unicode(r"y(x_0)=y_0"), "y(x₀)=y₀");
        assert_eq!(to_unicode(r"\frac{a+b}{2}"), "(a+b)/2");
        assert_eq!(to_unicode(r"\frac{1}{2}"), "1/2");
        assert_eq!(to_unicode(r"\frac{\sqrt{\pi}}{2}"), "√π/2");
        assert_eq!(to_unicode(r"\sqrt{x^2+1}"), "√(x²+1)");
        assert_eq!(to_unicode(r"\sqrt[3]{8}"), "∛8");
        assert_eq!(to_unicode(r"\mathbb{R}^n"), "ℝⁿ");
        assert_eq!(to_unicode(r"\sum_{i=1}^{n} i"), "∑ᵢ₌₁ⁿ i");
        assert_eq!(to_unicode(r"e^{i\pi} = -1"), "e^(iπ) = −1");
        assert_eq!(to_unicode(r"x_{max}"), "xₘₐₓ");
        assert_eq!(to_unicode(r"x_{\beta k}"), "xᵦₖ");
        assert_eq!(to_unicode(r"x_{\alpha}"), "x_α");
        assert_eq!(to_unicode(r"\vec{v}"), "v\u{20D7}");
        assert_eq!(to_unicode(r"a \leq b \neq c"), "a ≤ b ≠ c");
        assert_eq!(to_unicode(r"\left( x \right)"), "( x )");
        assert_eq!(to_unicode(r"\text{if } x > 0"), "if x > 0");
        assert_eq!(to_unicode(r"\unknown{x}"), "unknownx");
    }

    /// 模型写的公式不可信：嵌套再深也不爆栈，找不到 `]` 的可选参数连着写也是线性时间
    #[test]
    fn hostile_input_is_bounded() {
        let deep = format!("{}x{}", "{".repeat(200_000), "}".repeat(200_000));
        assert_eq!(to_unicode(&deep), "x");
        assert!(to_unicode(&r"\vec".repeat(200_000)).len() < 2_000_000);
        let t = std::time::Instant::now();
        let _ = to_unicode(&r"\sqrt[".repeat(5_000));
        let _ = to_unicode(&r"\sqrt[\frac[".repeat(5_000));
        assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
        // 正常的可选参数照旧；方括号里再写可选参数时按 LaTeX 的规矩配第一个 `]`
        assert_eq!(to_unicode(r"\sqrt[n]{x}"), "ⁿ√x");
        assert_eq!(to_unicode(r"[a, b]"), "[a, b]");
        assert_eq!(to_unicode(r"\sqrt[{a]}]{x}"), "^(a])√x", "大括号里的 ] 不结束可选参数");
    }

    /// 落单的 \( 与长短不一的落单反引号很多时也是线性时间
    #[test]
    fn many_unpaired_delimiters_stay_linear() {
        let t = std::time::Instant::now();
        let opens = r"\( x ".repeat(100_000);
        assert_eq!(normalize_delims(&opens), opens);
        let ticks: String = (1..600).map(|n| format!("{} \\(a\\) ", "`".repeat(n))).collect();
        let _ = normalize_delims(&ticks);
        assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
        assert_eq!(normalize_delims(r"`\(x\)` 与 \(y\) 和 ``a`b`` \(z\)"), r"`\(x\)` 与 $y$ 和 ``a`b`` $z$");
    }

    /// 多出来的 `}` 不把后面整段丢掉
    #[test]
    fn stray_close_brace_keeps_the_rest() {
        assert_eq!(to_unicode(r"a } b"), "a b");
    }

    #[test]
    fn broken_input_does_not_panic() {
        for s in [r"\", "^", "_", "{", "}", r"\frac{", r"\sqrt[", "x^{", r"\begin{cases", "€^€"] {
            let _ = to_unicode(s);
        }
    }

    #[test]
    fn backslash_delimiters_become_dollars_outside_code() {
        assert_eq!(normalize_delims(r"见 \(x^2\) 与 \[a=b\]"), "见 $x^2$ 与 $$a=b$$");
        assert_eq!(normalize_delims("\\[\na=b\n\\]\n"), "$$\na=b\n$$\n");
        assert_eq!(normalize_delims(r"`\(x\)` 不动"), r"`\(x\)` 不动");
        assert_eq!(normalize_delims("```\n\\(x\\)\n```\n"), "```\n\\(x\\)\n```\n");
        assert_eq!(normalize_delims(r"落单的 \[1"), r"落单的 \[1");
    }
}
