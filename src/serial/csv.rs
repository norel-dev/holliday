//! Lines of CSV, as RFC 4180 has them: every value is
//! quoted, a quote in one is doubled, and a line ends in
//! CRLF.
//!
//! A value that is null is the one that is not quoted, but
//! written as a bare `NULL`: CSV has no null of its own,
//! and this is what MySQL reads as one, while it reads
//! `"NULL"` as text.

/// The values as one line, its end included.
pub fn line<'a>(
    values: impl IntoIterator<Item = Option<&'a str>>
) -> String {
    let values: Vec<String> = values
        .into_iter()
        .map(|value| {
            match value {
                Some(text) => {
                    format!(
                        "\"{}\"",
                        text.replace('"', "\"\"")
                    )
                }
                None => String::from("NULL"),
            }
        })
        .collect();
    format!("{}\r\n", values.join(","))
}

#[cfg(test)]
mod tests {
    use super::line;

    #[test]
    fn every_value_is_quoted_and_the_line_ends_in_crlf() {
        assert_eq!(
            line([Some("a"), Some(""), Some("1")]),
            "\"a\",\"\",\"1\"\r\n"
        );
    }

    #[test]
    fn quotes_are_doubled_and_all_else_is_kept() {
        assert_eq!(
            line([Some(
                "say \"hi\", C:\\dir\nand\r\nmore"
            )]),
            "\"say \"\"hi\"\", C:\\dir\nand\r\nmore\"\r\n"
        );
    }

    #[test]
    fn a_null_is_told_from_the_text_null() {
        assert_eq!(
            line([None, Some("NULL")]),
            "NULL,\"NULL\"\r\n"
        );
    }
}
