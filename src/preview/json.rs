//! Lays out JSON over several lines without touching what it says: numbers
//! keep all their digits, and keys their order.

const INDENT: &str = "  ";

/// `json`, which has to be valid, with every value on a line of its own.
pub fn format(json: &str) -> String {
    let mut text = String::with_capacity(json.len() * 2);
    let mut depth = 0;
    let mut characters = json.chars().peekable();
    let line = |text: &mut String, depth: usize| {
        text.push('\n');
        text.extend(std::iter::repeat_n(INDENT, depth));
    };
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                text.push('"');
                while let Some(character) = characters.next() {
                    text.push(character);
                    match character {
                        '\\' => text.extend(characters.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' | '[' => {
                text.push(character);
                while characters
                    .next_if(|next| next.is_ascii_whitespace())
                    .is_some()
                {}
                if let Some(close) = characters.next_if(|next| matches!(next, '}' | ']')) {
                    text.push(close);
                } else {
                    depth += 1;
                    line(&mut text, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut text, depth);
                text.push(character);
            }
            ',' => {
                text.push(',');
                line(&mut text, depth);
            }
            ':' => text.push_str(": "),
            character if character.is_ascii_whitespace() => {}
            character => text.push(character),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_get_their_own_lines_and_keep_their_digits() {
        let json = r#"{"b":[1,2.50,{}],"a":{"x": "y, {\"z\"}: \\"}, "big":123456789012345678901234567890, "none": [ ]}"#;
        let expected = r#"{
  "b": [
    1,
    2.50,
    {}
  ],
  "a": {
    "x": "y, {\"z\"}: \\"
  },
  "big": 123456789012345678901234567890,
  "none": []
}"#;
        assert_eq!(format(json), expected);
        assert_eq!(format(expected), expected);
    }
}
