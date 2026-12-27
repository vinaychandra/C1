pub(crate) const RUNTIME: &str = "#[panic_handler]\nfn panic(_: &core::panic::PanicInfo<'_>) -> ! { core::arch::wasm32::unreachable() }\n";

pub(crate) fn wrap(source: &str) -> String {
    let mut wrapped = String::from("#![no_std]\n");
    let mut tokens = Tokens(source);
    let (mut depth, mut copied) = (0usize, 0);
    while let Some(token) = tokens.next() {
        match token {
            "{" | "[" | "(" => depth += 1,
            "}" | "]" | ")" => depth = depth.saturating_sub(1),
            "pub" if depth == 0 && public_function(tokens.clone()) => {
                let at = source.len() - tokens.0.len() - token.len();
                wrapped.push_str(&source[copied..at]);
                wrapped.push_str("#[unsafe(no_mangle)] ");
                copied = at;
            }
            _ => {}
        }
    }
    wrapped.push_str(&source[copied..]);
    wrapped.push_str("\nmod __c1_runtime;\n");
    wrapped
}

fn public_function(tokens: Tokens<'_>) -> bool {
    for token in tokens {
        match token {
            "fn" => return true,
            "const" | "async" | "unsafe" | "extern" => {}
            abi if abi.starts_with('"') => {}
            _ => return false,
        }
    }
    false
}

// Only locate function qualifiers; let rustc parse and check the actual Rust.
#[derive(Clone)]
struct Tokens<'a>(&'a str);

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            self.0 = self.0.trim_start();
            if self.0.starts_with("//") {
                self.0 = self.0.find('\n').map_or("", |n| &self.0[n..]);
            } else if self.0.starts_with("/*") {
                self.0 = &self.0[block_comment(self.0)..];
            } else {
                break;
            }
        }
        let first = self.0.chars().next()?;
        let size = literal(self.0).unwrap_or_else(|| {
            if word(first) {
                self.0.find(|c: char| !word(c)).unwrap_or(self.0.len())
            } else {
                first.len_utf8()
            }
        });
        let (token, rest) = self.0.split_at(size);
        self.0 = rest;
        Some(token)
    }
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii() && !c.is_whitespace()
}

fn block_comment(source: &str) -> usize {
    let mut depth = 1;
    let mut i = 2;
    while let Some(pair) = source.as_bytes().get(i..i + 2) {
        match pair {
            b"/*" => depth += 1,
            b"*/" => {
                depth -= 1;
                if depth == 0 {
                    return i + 2;
                }
            }
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    source.len()
}

fn literal(source: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let prefix = usize::from(matches!(bytes.first(), Some(b'b' | b'c')));
    match *bytes.get(prefix)? {
        b'r' => {
            let hashes = bytes[prefix + 1..]
                .iter()
                .take_while(|&&b| b == b'#')
                .count();
            let start = prefix + 1 + hashes;
            if bytes.get(start) != Some(&b'"') {
                // A raw identifier is one token, never a `pub`/`fn` keyword.
                return (prefix == 0 && hashes == 1 && source[start..].starts_with(word)).then(
                    || {
                        start
                            + source[start..]
                                .find(|c: char| !word(c))
                                .unwrap_or(source.len() - start)
                    },
                );
            }
            for (i, &b) in bytes.iter().enumerate().skip(start + 1) {
                if b == b'"'
                    && bytes
                        .get(i + 1..i + 1 + hashes)
                        .is_some_and(|s| s.iter().all(|&b| b == b'#'))
                {
                    return Some(i + 1 + hashes);
                }
            }
            Some(source.len())
        }
        b'"' => {
            let mut escaped = false;
            for (i, &b) in bytes.iter().enumerate().skip(prefix + 1) {
                if !escaped && b == b'"' {
                    return Some(i + 1);
                }
                escaped = !escaped && b == b'\\';
            }
            Some(source.len())
        }
        b'\'' if bytes.get(prefix + 1) == Some(&b'\\') => {
            // An escaped character, not a lifetime. Skip the escape itself.
            source.get(prefix + 3..)?.find('\'').map(|n| n + prefix + 4)
        }
        b'\'' => {
            let end = prefix + 1 + source.get(prefix + 1..)?.chars().next()?.len_utf8();
            (*bytes.get(end)? == b'\'').then_some(end + 1)
        }
        _ => None,
    }
}
