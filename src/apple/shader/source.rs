/// Lines and tokens of Metal source, without comments.
pub fn measure_metal_source(source: &str) -> (usize, usize) {
    let stripped = strip_comments(source);
    let code_loc = stripped.lines().filter(|line| !line.trim().is_empty()).count();
    let mut code_tokens = 0usize;
    let mut in_word = false;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if !in_word {
                code_tokens += 1;
                in_word = true;
            }
        } else if ch.is_whitespace() {
            in_word = false;
        } else {
            in_word = false;
            code_tokens += 1;
        }
    }
    (code_loc, code_tokens)
}

fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' | '\'' => {
                let quote = ch;
                out.push(ch);
                while let Some(inner) = chars.next() {
                    out.push(inner);
                    if inner == '\\' {
                        if let Some(escaped) = chars.next() {
                            out.push(escaped);
                        }
                    } else if inner == quote {
                        break;
                    }
                }
            },
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                for inner in chars.by_ref() {
                    if inner == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            },
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                out.push(' ');
                while let Some(inner) = chars.next() {
                    if inner == '\n' {
                        out.push('\n');
                    } else if inner == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
            },
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::apple::shader::source::measure_metal_source;

    #[test]
    fn ignores_comments() {
        let src = r#"
// line comment
kernel void k(device float *out) {
    /* block
       comment */
    const char *s = "// kept in string";
    int/*split*/x = 1;
}
"#;
        let (loc, tokens) = measure_metal_source(src);
        assert_eq!(loc, 4);
        assert!(tokens >= 20);
    }
}
