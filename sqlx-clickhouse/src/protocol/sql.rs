//! A tokenizer for the parts of ClickHouse SQL that the driver must understand.

use std::ops::Range;

use memchr::memmem;

use crate::protocol::type_parser;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Token<'a> {
    /// A keyword, an unquoted identifier or a number.
    Word(&'a str),
    Open,
    Close,
    Semicolon,
    /// `?`
    Placeholder,
    /// `??`, which stands for a literal `?`.
    EscapedPlaceholder,
    /// `{name:Type}`
    Parameter {
        name: &'a str,
        ty: &'a str,
    },
    /// The keyword before the rows of an `INSERT` statement.
    Values,
    /// The inline data that follows `INSERT … FORMAT <name>`.
    Data,
    Other,
}

impl Token<'_> {
    pub(crate) fn is_word(&self, word: &str) -> bool {
        matches!(self, Token::Word(w) if w.eq_ignore_ascii_case(word))
    }
}

/// An iterator over the tokens of a query. It skips white space and comments.
pub(crate) struct Tokens<'a> {
    sql: &'a str,
    pos: usize,
    depth: usize,
    section: Section,
    previous: Previous,
}

/// The part of a statement, to find the start of the data of an `INSERT`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Start,
    /// An `INSERT` statement, up to its query or its data.
    Insert,
    /// The query of an `INSERT` statement.
    Query,
    Data,
    Other,
}

/// The meaning of the previous token for the next one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Previous {
    /// An expression or a name must follow, so the next word is not a clause.
    Incomplete,
    Complete,
    /// The name of a format must follow.
    Format,
}

/// The keywords that a name or an expression must follow.
const INCOMPLETE: &[&str] = &[
    "ALL", "AND", "ANY", "AS", "BETWEEN", "BY", "CASE", "DISTINCT", "DIV", "ELSE", "FROM",
    "HAVING", "ILIKE", "IN", "INTERVAL", "INTO", "IS", "JOIN", "LIKE", "LIMIT", "MOD", "NOT",
    "OFFSET", "ON", "OR", "PREWHERE", "QUALIFY", "REGEXP", "SELECT", "SET", "SETTINGS", "TABLE",
    "THEN", "USING", "WHEN", "WHERE", "WITH",
];

/// The keywords that can follow a name or an expression, so they are not the name of a format.
const AFTER_EXPRESSION: &[&str] = &[
    "AND",
    "ANTI",
    "ANY",
    "ARRAY",
    "AS",
    "ASC",
    "ASOF",
    "BETWEEN",
    "CROSS",
    "DESC",
    "DIV",
    "ELSE",
    "END",
    "EXCEPT",
    "FINAL",
    "FROM",
    "FULL",
    "GLOBAL",
    "GROUP",
    "HAVING",
    "ILIKE",
    "IN",
    "INNER",
    "INTERSECT",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "MOD",
    "NOT",
    "NULLS",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "PREWHERE",
    "QUALIFY",
    "REGEXP",
    "RIGHT",
    "SAMPLE",
    "SEMI",
    "SETTINGS",
    "THEN",
    "UNION",
    "USING",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

fn is_one_of(word: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|k| k.eq_ignore_ascii_case(word))
}

pub(crate) fn tokens(sql: &str) -> Tokens<'_> {
    Tokens {
        sql,
        pos: 0,
        depth: 0,
        section: Section::Start,
        previous: Previous::Complete,
    }
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$')
}

/// The server also skips the invisible characters that a copy from a document can contain.
fn is_whitespace(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '\u{180e}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}'
        )
}

impl<'a> Tokens<'a> {
    fn rest(&self) -> &'a [u8] {
        &self.sql.as_bytes()[self.pos..]
    }

    fn skip_past(&mut self, needle: &[u8]) {
        self.pos = match memmem::find(self.rest(), needle) {
            Some(index) => self.pos + index + needle.len(),
            None => self.sql.len(),
        };
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            match self.rest() {
                [b, ..] if b.is_ascii_whitespace() => self.pos += 1,
                [b'-', b'-', ..] | [b'/', b'/', ..] | [b'#', b' ' | b'!', ..] => {
                    self.skip_past(b"\n")
                }
                [b'/', b'*', ..] => self.skip_block_comment(),
                [b, ..] if !b.is_ascii() => match self.next_char().filter(|c| is_whitespace(*c)) {
                    Some(c) => self.pos += c.len_utf8(),
                    None => return,
                },
                _ => return,
            }
        }
    }

    fn next_char(&self) -> Option<char> {
        self.sql[self.pos..].chars().next()
    }

    fn skip_block_comment(&mut self) {
        let mut depth = 0usize;
        loop {
            match self.rest() {
                [] => return,
                [b'/', b'*', ..] => {
                    depth += 1;
                    self.pos += 2;
                }
                [b'*', b'/', ..] => {
                    depth -= 1;
                    self.pos += 2;
                    if depth == 0 {
                        return;
                    }
                }
                _ => self.pos += 1,
            }
        }
    }

    fn skip_quoted(&mut self, quote: u8) {
        self.pos += 1;
        loop {
            match self.rest() {
                [] => return,
                [b'\\', _, ..] => self.pos += 2,
                [b, next, ..] if *b == quote && *next == quote => self.pos += 2,
                [b, ..] => {
                    self.pos += 1;
                    if *b == quote {
                        return;
                    }
                }
            }
        }
    }

    fn skip_word(&mut self) {
        while self.rest().first().is_some_and(|b| is_word_byte(*b)) {
            self.pos += 1;
        }
    }

    /// Skips a character that is not in ASCII, or a string in curly quotes, which has no escapes.
    fn skip_unicode(&mut self) {
        let c = self.next_char();
        self.pos += c.map_or(0, char::len_utf8);
        match c {
            Some('‘') => self.skip_past("’".as_bytes()),
            Some('“') => self.skip_past("”".as_bytes()),
            _ => {}
        }
    }

    /// Finds the clauses of an `INSERT` statement that data follows. Updates the state.
    fn classify(&mut self, start: usize, token: Token<'a>) -> Token<'a> {
        let previous = std::mem::replace(&mut self.previous, Previous::Complete);
        let word = match token {
            Token::Word(word) => word,
            Token::Semicolon => {
                self.section = Section::Start;
                return token;
            }
            Token::Open => {
                self.previous = Previous::Incomplete;
                return token;
            }
            Token::Other => {
                // The end of a string, a quoted name, or a list completes an expression.
                let first = self.sql.as_bytes()[start];
                if matches!(first, b'!'..=b'~')
                    && !matches!(first, b'\'' | b'"' | b'`' | b']' | b'}' | b'$')
                {
                    self.previous = Previous::Incomplete;
                }
                return token;
            }
            _ => return token,
        };

        if self.section == Section::Start {
            self.section = if word.eq_ignore_ascii_case("INSERT") {
                Section::Insert
            } else {
                Section::Other
            };
        }
        if !matches!(self.section, Section::Insert | Section::Query) || self.depth > 0 {
            return token;
        }

        let keywords = match self.section {
            Section::Insert => &["TABLE"],
            _ => INCOMPLETE,
        };
        match previous {
            // This is a name, unless a different keyword follows, such as in `INTO TABLE`.
            Previous::Incomplete if !is_one_of(word, keywords) => {}
            Previous::Format if word.eq_ignore_ascii_case("VALUES") => return Token::Values,
            Previous::Format => self.section = Section::Data,
            Previous::Complete if word.eq_ignore_ascii_case("FORMAT") => {
                if self
                    .next_word()
                    .is_some_and(|next| !is_one_of(next, AFTER_EXPRESSION))
                {
                    self.previous = Previous::Format;
                }
            }
            Previous::Complete
                if self.section == Section::Insert && word.eq_ignore_ascii_case("VALUES") =>
            {
                return Token::Values;
            }
            _ => {
                if is_one_of(word, &["SELECT", "FROM", "WITH"]) {
                    self.section = Section::Query;
                }
                if is_one_of(word, INCOMPLETE) {
                    self.previous = Previous::Incomplete;
                }
            }
        }
        token
    }

    fn next_word(&self) -> Option<&'a str> {
        let mut lookahead = tokens(self.sql);
        lookahead.pos = self.pos;
        match lookahead.next()? {
            (_, Token::Word(word)) => Some(word),
            _ => None,
        }
    }

    /// Skips `$tag$ … $tag$`. Returns `false` if there is no such string at this position.
    fn skip_heredoc(&mut self) -> bool {
        let rest = self.rest();
        let Some(tag_len) = memchr::memchr(b'$', &rest[1..]).map(|index| index + 2) else {
            return false;
        };
        let tag = &rest[..tag_len];
        let is_tag = tag[1..tag_len - 1]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_');
        let Some(end) = memmem::find(&rest[tag_len..], tag).filter(|_| is_tag) else {
            return false;
        };
        self.pos += tag_len + end + tag_len;
        true
    }

    /// Reads `{name:Type}`. Other braces are a map literal or a syntax error.
    fn parameter(&mut self) -> Option<Token<'a>> {
        let start = self.pos + 1;
        let body = &self.sql[start..];
        let colon = body.find(':')?;
        let name = body[..colon].trim();
        let is_identifier = !name.is_empty()
            && !name.as_bytes()[0].is_ascii_digit()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !is_identifier {
            return None;
        }

        let mut lookahead = tokens(self.sql);
        lookahead.pos = start + colon + 1;
        let type_start = lookahead.pos;
        loop {
            match lookahead.rest() {
                [] => return None,
                [b'}', ..] => break,
                [b @ (b'\'' | b'`' | b'"'), ..] => lookahead.skip_quoted(*b),
                _ => lookahead.pos += 1,
            }
        }
        let ty = self.sql[type_start..lookahead.pos].trim();
        self.pos = lookahead.pos + 1;
        Some(Token::Parameter { name, ty })
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = (Range<usize>, Token<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if self.section == Section::Data {
            let start = self.pos;
            self.pos = self.sql.len();
            return (start < self.pos).then_some((start..self.pos, Token::Data));
        }

        self.skip_whitespace_and_comments();
        let start = self.pos;

        let token = match *self.rest() {
            [] => return None,
            [b'?', b'?', ..] => {
                self.pos += 2;
                Token::EscapedPlaceholder
            }
            [b'$', ..] if self.skip_heredoc() => Token::Other,
            [byte, ..] => match byte {
                b'\'' | b'"' | b'`' => {
                    self.skip_quoted(byte);
                    Token::Other
                }
                _ if is_word_byte(byte) => {
                    self.skip_word();
                    Token::Word(&self.sql[start..self.pos])
                }
                _ if !byte.is_ascii() => {
                    self.skip_unicode();
                    Token::Other
                }
                b'{' => self.parameter().unwrap_or_else(|| {
                    self.pos += 1;
                    Token::Other
                }),
                _ => {
                    self.pos += 1;
                    match byte {
                        b'?' => Token::Placeholder,
                        b'(' => {
                            self.depth += 1;
                            Token::Open
                        }
                        b')' => {
                            self.depth = self.depth.saturating_sub(1);
                            Token::Close
                        }
                        b';' => Token::Semicolon,
                        _ => Token::Other,
                    }
                }
            },
        };

        let token = self.classify(start, token);
        Some((start..self.pos, token))
    }
}

/// Split a script into statements. The result does not include empty statements.
pub(crate) fn split(sql: &str) -> Vec<&str> {
    let mut statements = Vec::new();
    let mut start = None;
    let mut end = 0;
    for (range, token) in tokens(sql) {
        if token == Token::Semicolon {
            statements.extend(start.take().map(|start| &sql[start..end]));
        } else {
            start.get_or_insert(range.start);
            end = range.end;
        }
    }
    statements.extend(start.map(|start| &sql[start..end]));
    statements
}

/// Get an `INSERT` statement without the values or the inline data.
pub(crate) fn before_data(sql: &str) -> &str {
    for (range, token) in tokens(sql) {
        match token {
            Token::Data => return &sql[..range.start],
            Token::Values => return &sql[..range.end],
            _ => {}
        }
    }
    sql
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatementKind {
    /// A query that returns rows and does not change data.
    Select,
    /// Another statement that does not change data, such as `SHOW`.
    Metadata,
    Insert,
    /// A statement that changes the state of the session.
    Session,
    Other,
}

impl StatementKind {
    pub(crate) fn is_read_only(self) -> bool {
        matches!(self, Self::Select | Self::Metadata)
    }
}

pub(crate) fn kind(sql: &str) -> StatementKind {
    let mut depth = 0usize;
    let mut words = tokens(sql).filter_map(|(_, token)| {
        match token {
            Token::Open => depth += 1,
            Token::Close => depth = depth.saturating_sub(1),
            _ => {}
        }
        match token {
            Token::Word(word) => Some((depth, word.to_ascii_uppercase())),
            _ => None,
        }
    });

    let Some((_, first)) = words.next() else {
        return StatementKind::Other;
    };
    match &*first {
        "SELECT" | "FROM" => StatementKind::Select,
        "WITH" => {
            if words.any(|(depth, word)| depth == 0 && word == "INSERT") {
                StatementKind::Insert
            } else {
                StatementKind::Select
            }
        }
        "SHOW" | "DESCRIBE" | "DESC" | "EXISTS" | "EXPLAIN" => StatementKind::Metadata,
        "INSERT" => StatementKind::Insert,
        "SET" | "USE" | "BEGIN" | "START" | "COMMIT" | "ROLLBACK" | "EXECUTE" => {
            StatementKind::Session
        }
        "CREATE" | "ATTACH" | "DROP" => {
            let is_temporary = words
                .take(4)
                .take_while(|(_, word)| !matches!(&**word, "TABLE" | "VIEW" | "DATABASE"))
                .any(|(_, word)| word == "TEMPORARY");
            if is_temporary {
                StatementKind::Session
            } else {
                StatementKind::Other
            }
        }
        _ => StatementKind::Other,
    }
}

/// Write `value` as a string literal.
pub(crate) fn write_string_literal(value: &[u8], out: &mut Vec<u8>) {
    out.push(b'\'');
    for byte in value {
        match byte {
            b'\'' | b'\\' => out.extend([b'\\', *byte]),
            0 => out.extend_from_slice(b"\\0"),
            _ => out.push(*byte),
        }
    }
    out.push(b'\'');
}

/// Write `value` as the text of a query parameter, which the server reads as a TSV field.
pub(crate) fn escape_parameter(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    for byte in value {
        match byte {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            0 => out.extend_from_slice(b"\\0"),
            _ => out.push(*byte),
        }
    }
    out
}

/// Quote a name so that it is safe to use as an identifier in a query.
pub(crate) fn quote_identifier(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    crate::type_info::write_quoted(&mut out, '`', name)
        .expect("BUG: writing to a `String` does not fail");
    out
}

/// Quote a table name that can have a database name before it.
pub(crate) fn quote_table_name(name: &str) -> String {
    let mut parts = Vec::new();
    let mut rest = name;
    loop {
        let (part, tail) = match type_parser::unquote(rest) {
            Some((part, len)) => (part, &rest[len..]),
            None => {
                let end = rest.find('.').unwrap_or(rest.len());
                (rest[..end].to_owned(), &rest[end..])
            }
        };
        parts.push(quote_identifier(&part));
        match tail.strip_prefix('.') {
            Some(tail) => rest = tail,
            None => return parts.join("."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(sql: &str) -> usize {
        tokens(sql)
            .filter(|(_, token)| *token == Token::Placeholder)
            .count()
    }

    #[test]
    fn finds_placeholders_outside_literals_and_comments() {
        for (sql, count) in [
            ("SELECT ?, ?", 2),
            ("SELECT '?', \"?\", `?`, ?", 1),
            (r"SELECT 'it\'s ?', 'it''s ?', ?", 1),
            ("SELECT 1 -- ?\n, ?", 1),
            ("SELECT 1 // ?\n, ?", 1),
            ("SELECT 1 # ?\n, ?", 1),
            ("SELECT /* ? /* ? */ ? */ ?", 1),
            ("SELECT $tag$ ? $ ' $tag$, $$?$$, ?", 1),
            ("SELECT a ?? b : c, ?", 1),
            ("SELECT {'?': ?}", 1),
            ("SELECT 'unterminated ?", 0),
            ("SELECT ‘it's ?’, “a\"?”, ?", 1),
            ("SELECT\u{a0}? –, ?", 2),
        ] {
            assert_eq!(placeholders(sql), count, "{sql}");
        }
    }

    #[test]
    fn finds_native_parameters() {
        let parameters: Vec<_> = tokens(
            "SELECT {id: UInt64}, {e:Enum8('}' = 1)}, {'a': 1}, {1:2}, '{x:Int8}', { t : Date }",
        )
        .filter_map(|(_, token)| match token {
            Token::Parameter { name, ty } => Some((name, ty)),
            _ => None,
        })
        .collect();
        assert_eq!(
            parameters,
            [("id", "UInt64"), ("e", "Enum8('}' = 1)"), ("t", "Date")]
        );
    }

    #[test]
    fn splits_scripts() {
        assert_eq!(
            split("CREATE TABLE a (x String DEFAULT ';'); -- one;\n\n;SELECT 1;  /* end; */"),
            ["CREATE TABLE a (x String DEFAULT ';')", "SELECT 1"]
        );
        assert!(split(" -- nothing\n ; ").is_empty());
    }

    #[test]
    fn does_not_split_inline_data() {
        let sql = "INSERT INTO t FORMAT JSONEachRow {\"a\": \"x;y ? '\"}\n{\"a\": 2}";
        assert_eq!(split(sql), [sql]);
        assert_eq!(placeholders(sql), 0);

        assert_eq!(
            split("INSERT INTO t FORMAT Values (1); SELECT 2"),
            ["INSERT INTO t FORMAT Values (1)", "SELECT 2"]
        );
        for start in [
            "INTO format",
            "INTO db.format",
            "INTO TABLE format",
            "INTO t SELECT a, format FROM s WHERE",
            "INTO t SELECT format AS a FROM s WHERE",
            "INTO t SELECT a format FROM s WHERE",
            "INTO t SELECT * FROM s WHERE format = 1 AND",
            "INTO t SELECT * FROM s WHERE a = format OR",
            "INTO t SELECT * FROM s ORDER BY format LIMIT",
            "INTO t SELECT * FROM format('CSV', '1') WHERE",
            "INTO t SELECT format(a, b),",
        ] {
            let sql = format!("INSERT {start} ?; SELECT 2");
            assert_eq!(split(&sql).len(), 2, "{sql}");
            assert_eq!(placeholders(&sql), 1, "{sql}");
        }
        for start in [
            "INTO t",
            "INTO t (a, format)",
            "INTO `t`",
            "INTO format",
            "INTO TABLE set",
            "INTO t SETTINGS async_insert = 1",
            "INTO t SELECT a FROM input('a String')",
        ] {
            let sql = format!("INSERT {start} FORMAT CSV\n1;?");
            assert_eq!(split(&sql).len(), 1, "{sql}");
            assert_eq!(placeholders(&sql), 0, "{sql}");
        }
    }

    #[test]
    fn finds_the_rows_of_an_insert() {
        for sql in [
            "INSERT INTO t VALUES",
            "INSERT INTO values VALUES",
            "INSERT INTO t (values) SETTINGS a = 1 VALUES",
            "INSERT INTO t FORMAT Values",
        ] {
            assert_eq!(before_data(&format!("{sql} (?)")), sql);
        }
        for sql in [
            "INSERT INTO t SELECT * FROM values('a Int8', 1) WHERE a = ?",
            "INSERT INTO t SELECT values FROM s",
            "INSERT INTO t SELECT a values, ? FROM s",
        ] {
            assert_eq!(before_data(sql), sql);
        }
    }

    #[test]
    fn classifies_statements() {
        use StatementKind::*;
        for (sql, expected) in [
            ("/* x */ select 1", Select),
            ("(SELECT 1) UNION ALL (SELECT 2)", Select),
            ("WITH 1 AS insert_id SELECT insert_id", Select),
            ("WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x", Insert),
            ("INSERT INTO t VALUES (1)", Insert),
            ("SHOW TABLES", Metadata),
            ("EXPLAIN INSERT INTO t VALUES", Metadata),
            ("SET max_threads = 1", Session),
            ("CREATE TEMPORARY TABLE t (a Int8)", Session),
            ("CREATE OR REPLACE TEMPORARY TABLE t (a Int8)", Session),
            ("CREATE TABLE temporary (a Int8)", Other),
            ("ALTER TABLE t DELETE WHERE 1", Other),
            ("", Other),
        ] {
            assert_eq!(kind(sql), expected, "{sql}");
        }
    }

    #[test]
    fn quotes_names() {
        assert_eq!(quote_identifier("a`b\\"), r"`a\`b\\`");
        assert_eq!(quote_table_name("db.t"), "`db`.`t`");
        assert_eq!(quote_table_name("`d.b`.t"), "`d.b`.`t`");
        assert_eq!(quote_table_name("t; DROP TABLE x"), "`t; DROP TABLE x`");
    }
}
