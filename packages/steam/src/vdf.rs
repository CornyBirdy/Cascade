//! Valve's KeyValues text (`.vdf`, `.acf`): quoted keys, each followed by a
//! quoted value or a `{ }` block of more of them.

#[derive(Debug, PartialEq)]
pub enum Vdf {
    Text(String),
    Block(Vec<(String, Vdf)>),
}

impl Vdf {
    /// A key in a block (keys are matched as Steam does, ignoring case).
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Block(list) => list.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v),
            Vdf::Text(_) => None,
        }
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Vdf::Text(s) => Some(s),
            Vdf::Block(_) => None,
        }
    }

    pub fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Block(list) => list,
            Vdf::Text(_) => &[],
        }
    }
}

enum Token {
    Text(String),
    Open,
    Close,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' => out.push(Token::Open),
            '}' => out.push(Token::Close),
            '/' if it.peek() == Some(&'/') => {
                for c in it.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut s = String::new();
                while let Some(c) = it.next() {
                    match c {
                        '"' => break,
                        '\\' => match it.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(o) => s.push(o),
                            None => {}
                        },
                        o => s.push(o),
                    }
                }
                out.push(Token::Text(s));
            }
            c if c.is_whitespace() => {}
            // An unquoted word (some files have them).
            c => {
                let mut s = String::from(c);
                while let Some(&n) = it.peek() {
                    if n.is_whitespace() || n == '{' || n == '}' || n == '"' {
                        break;
                    }
                    s.push(n);
                    it.next();
                }
                out.push(Token::Text(s));
            }
        }
    }
    out
}

fn block(toks: &mut std::iter::Peekable<std::vec::IntoIter<Token>>) -> Vec<(String, Vdf)> {
    let mut list = Vec::new();
    while let Some(t) = toks.next() {
        let key = match t {
            Token::Text(k) => k,
            Token::Close => break,
            Token::Open => continue,
        };
        match toks.next() {
            Some(Token::Text(v)) => list.push((key, Vdf::Text(v))),
            Some(Token::Open) => list.push((key, Vdf::Block(block(toks)))),
            Some(Token::Close) | None => break,
        }
    }
    list
}

/// The whole file as one block. Anything broken is cut short, never a panic.
pub fn parse(text: &str) -> Vdf {
    let mut toks = tokens(text).into_iter().peekable();
    Vdf::Block(block(&mut toks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_library_folders() {
        let text = r#""libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"apps"
		{
			"228980"		"494718338"
		}
	}
	"1"	{ "path" "D:\\SteamLibrary" }
}"#;
        let v = parse(text);
        let libs = v.get("LibraryFolders").unwrap().entries();
        assert_eq!(libs.len(), 2);
        assert_eq!(libs[0].1.str("path"), Some("C:\\Program Files (x86)\\Steam"));
        assert_eq!(libs[1].1.str("path"), Some("D:\\SteamLibrary"));
        assert_eq!(libs[0].1.get("apps").unwrap().str("228980"), Some("494718338"));
    }

    #[test]
    fn survives_broken_files() {
        let _ = parse("\"a\" { \"b\" ");
        let _ = parse("}}}{{\"");
        assert_eq!(parse(""), Vdf::Block(vec![]));
    }
}
