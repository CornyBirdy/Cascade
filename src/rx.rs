//! A small regular-expression engine for Bulk rename (see `renamer`), so
//! Cascade carries no regex library. It is a backtracking matcher over
//! characters, which is plenty for file names: literals and `.`, classes
//! (`[a-z]`, `[^0-9]`, `\d \w \s` and their capitals), anchors `^ $`, word
//! edges `\b \B`, groups `( )` and `(?: )`, alternation `|`, the quantifiers
//! `* + ? {n} {n,} {n,m}` (greedy, or lazy with a `?` after), back-references
//! `\1`, and look-ahead `(?= )` and `(?! )`. A pattern that would take
//! forever (nested quantifiers on a long name) gives up and finds nothing.

use std::cell::Cell;

#[derive(Debug, Clone)]
enum Node {
    Char(char),
    Any,
    Class(Vec<ClassItem>, bool),
    Start,
    End,
    Word(bool),
    Group(Box<Node>, Option<usize>),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: usize, max: usize, greedy: bool },
    Back(usize),
    Look { node: Box<Node>, negate: bool },
}

#[derive(Debug, Clone)]
enum ClassItem {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

/// Where each group matched (group 0 is the whole match), as character positions.
pub type Caps = Vec<Option<(usize, usize)>>;

pub struct Regex {
    root: Node,
    groups: usize,
    fold: bool,
    steps: Cell<u32>,
}

/// The most work one search may do before giving up.
const STEP_LIMIT: u32 = 400_000;

struct Parser {
    s: Vec<char>,
    i: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn alt(&mut self) -> Result<Node, String> {
        let mut alts = vec![self.seq()?];
        while self.eat('|') {
            alts.push(self.seq()?);
        }
        Ok(if alts.len() == 1 { alts.pop().unwrap_or(Node::Seq(vec![])) } else { Node::Alt(alts) })
    }

    fn seq(&mut self) -> Result<Node, String> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            items.push(self.quantified(atom)?);
        }
        Ok(Node::Seq(items))
    }

    fn quantified(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => (0, usize::MAX),
            Some('+') => (1, usize::MAX),
            Some('?') => (0, 1),
            Some('{') => match self.braces() {
                Some(r) => {
                    let greedy = !self.eat('?');
                    return Ok(Node::Repeat { node: Box::new(atom), min: r.0, max: r.1, greedy });
                }
                // Not a repeat after all: a literal brace.
                None => return Ok(atom),
            },
            _ => return Ok(atom),
        };
        self.i += 1;
        let greedy = !self.eat('?');
        Ok(Node::Repeat { node: Box::new(atom), min, max, greedy })
    }

    /// `{n}`, `{n,}` or `{n,m}` at the cursor; None (cursor unmoved) if it isn't one.
    fn braces(&mut self) -> Option<(usize, usize)> {
        let start = self.i;
        self.i += 1;
        let num = |p: &mut Parser| {
            let from = p.i;
            while p.peek().is_some_and(|c| c.is_ascii_digit()) {
                p.i += 1;
            }
            p.s[from..p.i].iter().collect::<String>().parse::<usize>().ok()
        };
        let lo = num(self);
        let result = match (lo, self.peek()) {
            (Some(n), Some('}')) => {
                self.i += 1;
                Some((n, n))
            }
            (Some(n), Some(',')) => {
                self.i += 1;
                let hi = num(self);
                if self.eat('}') {
                    Some((n, hi.unwrap_or(usize::MAX)))
                } else {
                    None
                }
            }
            _ => None,
        };
        if result.is_none() {
            self.i = start;
            // Take the brace as the literal it is.
            return None;
        }
        result
    }

    fn atom(&mut self) -> Result<Node, String> {
        let c = self.peek().ok_or("The pattern ends too soon")?;
        self.i += 1;
        Ok(match c {
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '(' => {
                let mut capture = true;
                let mut look = None;
                if self.eat('?') {
                    if self.eat(':') {
                        capture = false;
                    } else if self.eat('=') {
                        look = Some(false);
                    } else if self.eat('!') {
                        look = Some(true);
                    } else {
                        return Err("That kind of group isn't supported".into());
                    }
                }
                let index = if capture && look.is_none() {
                    self.groups += 1;
                    Some(self.groups)
                } else {
                    None
                };
                let inner = self.alt()?;
                if !self.eat(')') {
                    return Err("A ( has no matching )".into());
                }
                match look {
                    Some(negate) => Node::Look { node: Box::new(inner), negate },
                    None => Node::Group(Box::new(inner), index),
                }
            }
            ')' => return Err("A ) has no matching (".into()),
            '[' => self.class()?,
            '*' | '+' | '?' => return Err(format!("Nothing before {c} to repeat")),
            '\\' => self.escape()?,
            c => Node::Char(c),
        })
    }

    fn escape(&mut self) -> Result<Node, String> {
        let c = self.peek().ok_or("A \\ at the end has nothing after it")?;
        self.i += 1;
        Ok(match c {
            'd' => Node::Class(vec![ClassItem::Digit(true)], false),
            'D' => Node::Class(vec![ClassItem::Digit(true)], true),
            'w' => Node::Class(vec![ClassItem::Word(true)], false),
            'W' => Node::Class(vec![ClassItem::Word(true)], true),
            's' => Node::Class(vec![ClassItem::Space(true)], false),
            'S' => Node::Class(vec![ClassItem::Space(true)], true),
            'b' => Node::Word(true),
            'B' => Node::Word(false),
            'n' => Node::Char('\n'),
            't' => Node::Char('\t'),
            'r' => Node::Char('\r'),
            '1'..='9' => Node::Back(c as usize - '0' as usize),
            c => Node::Char(c),
        })
    }

    fn class(&mut self) -> Result<Node, String> {
        let negate = self.eat('^');
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self.peek().ok_or("A [ has no matching ]")?;
            self.i += 1;
            if c == ']' && !first {
                break;
            }
            first = false;
            let lo = if c == '\\' {
                let e = self.peek().ok_or("A \\ at the end has nothing after it")?;
                self.i += 1;
                match e {
                    'd' => {
                        items.push(ClassItem::Digit(true));
                        continue;
                    }
                    'D' => {
                        items.push(ClassItem::Digit(false));
                        continue;
                    }
                    'w' => {
                        items.push(ClassItem::Word(true));
                        continue;
                    }
                    'W' => {
                        items.push(ClassItem::Word(false));
                        continue;
                    }
                    's' => {
                        items.push(ClassItem::Space(true));
                        continue;
                    }
                    'S' => {
                        items.push(ClassItem::Space(false));
                        continue;
                    }
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    e => e,
                }
            } else {
                c
            };
            // A range, unless the dash is the last thing before the ].
            if self.peek() == Some('-') && self.s.get(self.i + 1).is_some_and(|&n| n != ']') {
                self.i += 1;
                let mut hi = self.peek().ok_or("A [ has no matching ]")?;
                self.i += 1;
                if hi == '\\' {
                    hi = self.peek().ok_or("A \\ at the end has nothing after it")?;
                    self.i += 1;
                }
                if hi < lo {
                    return Err(format!("{lo}-{hi} is a range backwards"));
                }
                items.push(ClassItem::Range(lo, hi));
            } else {
                items.push(ClassItem::Range(lo, lo));
            }
        }
        Ok(Node::Class(items, negate))
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

impl ClassItem {
    fn has(&self, c: char, fold: bool) -> bool {
        match self {
            ClassItem::Range(a, b) => {
                (*a..=*b).contains(&c)
                    || fold && ((*a..=*b).contains(&lower(c)) || c.to_uppercase().any(|u| (*a..=*b).contains(&u)))
            }
            ClassItem::Digit(yes) => c.is_ascii_digit() == *yes,
            ClassItem::Word(yes) => is_word(c) == *yes,
            ClassItem::Space(yes) => c.is_whitespace() == *yes,
        }
    }
}

type Cont<'a> = &'a mut dyn FnMut(usize, &mut Caps) -> bool;

impl Regex {
    pub fn new(pattern: &str, ignore_case: bool) -> Result<Regex, String> {
        let mut p = Parser { s: pattern.chars().collect(), i: 0, groups: 0 };
        let root = p.alt()?;
        if p.i < p.s.len() {
            return Err("A ) has no matching (".into());
        }
        Ok(Regex { root, groups: p.groups, fold: ignore_case, steps: Cell::new(0) })
    }

    /// A regex that matches `text` exactly as written.
    pub fn literal(text: &str, ignore_case: bool) -> Regex {
        let items = text.chars().map(Node::Char).collect();
        Regex { root: Node::Seq(items), groups: 0, fold: ignore_case, steps: Cell::new(0) }
    }

    /// How many `( )` groups the pattern has.
    pub fn groups(&self) -> usize {
        self.groups
    }

    /// The first match at or after `from`, as positions in `text`.
    pub fn find(&self, text: &[char], from: usize) -> Option<Caps> {
        self.steps.set(0);
        for start in from..=text.len() {
            let mut caps: Caps = vec![None; self.groups + 1];
            let mut end = None;
            let ok = self.run(&self.root, text, start, &mut caps, &mut |j, _| {
                end = Some(j);
                true
            });
            if ok {
                if let Some(e) = end {
                    caps[0] = Some((start, e));
                    return Some(caps);
                }
            }
            if self.steps.get() > STEP_LIMIT {
                return None;
            }
        }
        None
    }

    fn same(&self, a: char, b: char) -> bool {
        a == b || self.fold && lower(a) == lower(b)
    }

    fn run(&self, node: &Node, t: &[char], i: usize, caps: &mut Caps, k: Cont) -> bool {
        let n = self.steps.get() + 1;
        self.steps.set(n);
        if n > STEP_LIMIT {
            return false;
        }
        match node {
            Node::Char(c) => t.get(i).is_some_and(|&x| self.same(x, *c)) && k(i + 1, caps),
            Node::Any => t.get(i).is_some_and(|&x| x != '\n') && k(i + 1, caps),
            Node::Class(items, negate) => {
                t.get(i).is_some_and(|&x| items.iter().any(|it| it.has(x, self.fold)) != *negate) && k(i + 1, caps)
            }
            Node::Start => i == 0 && k(i, caps),
            Node::End => i == t.len() && k(i, caps),
            Node::Word(edge) => {
                let before = i > 0 && is_word(t[i - 1]);
                let after = t.get(i).is_some_and(|&c| is_word(c));
                ((before != after) == *edge) && k(i, caps)
            }
            Node::Group(inner, index) => match index {
                None => self.run(inner, t, i, caps, k),
                Some(g) => {
                    let g = *g;
                    let old = caps[g];
                    let ok = self.run(inner, t, i, caps, &mut |j, caps: &mut Caps| {
                        let before = caps[g];
                        caps[g] = Some((i, j));
                        if k(j, caps) {
                            true
                        } else {
                            caps[g] = before;
                            false
                        }
                    });
                    if !ok {
                        caps[g] = old;
                    }
                    ok
                }
            },
            Node::Seq(items) => self.seq(items, t, i, caps, k),
            Node::Alt(alts) => {
                for a in alts {
                    if self.run(a, t, i, caps, k) {
                        return true;
                    }
                }
                false
            }
            Node::Repeat { node, min, max, greedy } => self.repeat(node, *min, *max, *greedy, 0, t, i, caps, k),
            Node::Back(g) => {
                let Some(Some((a, b))) = caps.get(*g).copied() else { return false };
                let len = b - a;
                if i + len > t.len() {
                    return false;
                }
                (0..len).all(|d| self.same(t[a + d], t[i + d])) && k(i + len, caps)
            }
            Node::Look { node, negate } => {
                let mut scratch = caps.clone();
                let found = self.run(node, t, i, &mut scratch, &mut |_, _| true);
                if found != *negate {
                    if found {
                        *caps = scratch;
                    }
                    k(i, caps)
                } else {
                    false
                }
            }
        }
    }

    fn seq(&self, items: &[Node], t: &[char], i: usize, caps: &mut Caps, k: Cont) -> bool {
        match items.split_first() {
            None => k(i, caps),
            Some((first, rest)) => self.run(first, t, i, caps, &mut |j, caps: &mut Caps| self.seq(rest, t, j, caps, k)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn repeat(
        &self,
        node: &Node,
        min: usize,
        max: usize,
        greedy: bool,
        count: usize,
        t: &[char],
        i: usize,
        caps: &mut Caps,
        k: Cont,
    ) -> bool {
        let more = |caps: &mut Caps, k: Cont| -> bool {
            count < max
                && self.run(node, t, i, caps, &mut |j, caps: &mut Caps| {
                    // A round that matched nothing can't go on for ever.
                    if j == i && count >= min {
                        return false;
                    }
                    self.repeat(node, min, max, greedy, count + 1, t, j, caps, k)
                })
        };
        // Greedy tries one more round first, lazy tries stopping first.
        if !greedy && count >= min && k(i, caps) {
            return true;
        }
        more(caps, k) || (greedy && count >= min && k(i, caps))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(p: &str, s: &str) -> Option<(usize, usize)> {
        let t: Vec<char> = s.chars().collect();
        Regex::new(p, false).unwrap().find(&t, 0).and_then(|c| c[0])
    }

    #[test]
    fn literals_and_classes() {
        assert_eq!(find("b+", "aabbbc"), Some((2, 5)));
        assert_eq!(find("[0-9]+", "IMG_2024.jpg"), Some((4, 8)));
        assert_eq!(find(r"\d{2}", "a1b22"), Some((3, 5)));
        assert_eq!(find("[^a-z]", "abC"), Some((2, 3)));
        assert_eq!(find("x", "abc"), None);
        assert_eq!(find("a.c", "abc"), Some((0, 3)));
        assert_eq!(find(r"\.", "a.b"), Some((1, 2)));
    }

    #[test]
    fn anchors_alternation_and_groups() {
        assert_eq!(find("^ab", "abab"), Some((0, 2)));
        assert_eq!(find("ab$", "abab"), Some((2, 4)));
        assert_eq!(find("cat|dog", "hotdog"), Some((3, 6)));
        assert_eq!(find("(?:ab)+", "xababy"), Some((1, 5)));
        assert_eq!(find(r"\bfoo\b", "a foo b"), Some((2, 5)));
        assert_eq!(find(r"\bfoo\b", "afoob"), None);
    }

    #[test]
    fn captures_and_backrefs() {
        let t: Vec<char> = "abcabc".chars().collect();
        let r = Regex::new("(a)(b)c", false).unwrap();
        let c = r.find(&t, 1).unwrap();
        assert_eq!(c[0], Some((3, 6)));
        assert_eq!(c[2], Some((4, 5)));
        let r = Regex::new(r"(\w)\1", false).unwrap();
        let t: Vec<char> = "abccd".chars().collect();
        assert_eq!(r.find(&t, 0).unwrap()[0], Some((2, 4)));
    }

    #[test]
    fn lazy_and_greedy() {
        assert_eq!(find("a.*b", "aXbYb"), Some((0, 5)));
        assert_eq!(find("a.*?b", "aXbYb"), Some((0, 3)));
        assert_eq!(find("a{2,3}", "aaaa"), Some((0, 3)));
        assert_eq!(find("a{2,}", "caaaa"), Some((1, 5)));
    }

    #[test]
    fn lookahead() {
        assert_eq!(find("a(?=b)", "acab"), Some((2, 3)));
        assert_eq!(find("a(?!b)", "abac"), Some((2, 3)));
    }

    #[test]
    fn ignore_case_and_empty_matches() {
        let t: Vec<char> = "Hello".chars().collect();
        assert!(Regex::new("hello", true).unwrap().find(&t, 0).is_some());
        assert!(Regex::new("hello", false).unwrap().find(&t, 0).is_none());
        assert_eq!(find("x*", "abc"), Some((0, 0)));
        assert_eq!(find("$", "abc"), Some((3, 3)));
    }

    #[test]
    fn bad_patterns_say_why() {
        assert!(Regex::new("(ab", false).is_err());
        assert!(Regex::new("ab)", false).is_err());
        assert!(Regex::new("[ab", false).is_err());
        assert!(Regex::new("*a", false).is_err());
        assert!(Regex::new("[z-a]", false).is_err());
    }

    #[test]
    fn runaway_patterns_give_up() {
        let t: Vec<char> = "a".repeat(40).chars().chain(['!']).collect();
        let r = Regex::new("(a+)+$", false).unwrap();
        assert!(r.find(&t, 0).is_none());
    }
}
