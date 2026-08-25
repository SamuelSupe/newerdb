use crate::{Diagnostic, Span, SqlState};

/// SQL keywords recognized by the parser.  Words not in this list are
/// emitted as identifiers (and are therefore still usable as column names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[allow(clippy::upper_case_acronyms)]
pub enum Keyword {
    All,
    Always,
    After,
    Authorization,
    Alter,
    Analyze,
    Action,
    And,
    Any,
    As,
    Asc,
    Atomic,
    Before,
    Begin,
    Between,
    Binary,
    Boolean,
    By,
    Case,
    Cascade,
    Column,
    Cast,
    Check,
    Commit,
    Connect,
    Conflict,
    Constraint,
    Create,
    Concurrently,
    Cross,
    Current,
    CurrentDate,
    CurrentTime,
    CurrentTimestamp,
    Database,
    Date,
    Day,
    Default,
    Deferrable,
    Deferred,
    Delete,
    DenseRank,
    Desc,
    Distinct,
    Do,
    Double,
    Drop,
    Each,
    Else,
    End,
    Escape,
    Except,
    Execute,
    Exists,
    Explain,
    False,
    Fetch,
    Filter,
    Following,
    First,
    FirstValue,
    Float,
    For,
    Foreign,
    From,
    Full,
    Generated,
    Grant,
    Group,
    Having,
    Hour,
    If,
    In,
    Index,
    Inner,
    Insert,
    Integer,
    Intersect,
    Into,
    Interval,
    Is,
    Isolation,
    Join,
    Json,
    Key,
    Level,
    Lateral,
    Matched,
    Last,
    LastValue,
    Leading,
    Left,
    Like,
    Limit,
    Local,
    Merge,
    Minute,
    Month,
    Natural,
    New,
    Old,
    No,
    Not,
    Null,
    Nulls,
    Offset,
    On,
    Of,
    Only,
    Or,
    Order,
    Outer,
    Preceding,
    Over,
    Partition,
    Password,
    Primary,
    Precision,
    Privileges,
    Procedure,
    Range,
    Rank,
    Recursive,
    References,
    Release,
    Rename,
    Replace,
    Returning,
    Restrict,
    Revoke,
    Role,
    Right,
    Rollback,
    Row,
    RowNumber,
    CurrentRow,
    Rows,
    Savepoint,
    Schema,
    Select,
    Set,
    Some,
    Start,
    Statement,
    Table,
    Then,
    Time,
    Timestamp,
    To,
    Trailing,
    Trigger,
    True,
    Truncate,
    Unbounded,
    Union,
    Unique,
    Update,
    User,
    Using,
    Usage,
    Values,
    Verbose,
    Varchar,
    View,
    When,
    Where,
    With,
    Window,
    WithTimezone,
    Without,
    Year,
    Zone,
    Chain,
    Add,
    BigInt,
    Char,
    Decimal,
    IntervalUnit,
    Lag,
    Lead,
    Real,
    SmallInt,
    Text,
    Transaction,
    Read,
    Write,
    Uncommitted,
    Committed,
    Repeatable,
    Serializable,
    Sequence,
    Function,
    Option,
    Unknown,
    Uuid,
    Varbinary,
}

impl Keyword {
    #[must_use]
    pub fn from_ascii(word: &str) -> Option<Self> {
        Some(match word {
            "ALL" => Self::All,
            "ALWAYS" => Self::Always,
            "AFTER" => Self::After,
            "AUTHORIZATION" => Self::Authorization,
            "ALTER" => Self::Alter,
            "ANALYZE" => Self::Analyze,
            "ACTION" => Self::Action,
            "AND" => Self::And,
            "ANY" => Self::Any,
            "AS" => Self::As,
            "ASC" => Self::Asc,
            "ATOMIC" => Self::Atomic,
            "BEFORE" => Self::Before,
            "BEGIN" => Self::Begin,
            "BETWEEN" => Self::Between,
            "BINARY" => Self::Binary,
            "BOOLEAN" | "BOOL" => Self::Boolean,
            "BY" => Self::By,
            "CASE" => Self::Case,
            "CASCADE" => Self::Cascade,
            "COLUMN" => Self::Column,
            "CAST" => Self::Cast,
            "CHECK" => Self::Check,
            "COMMIT" => Self::Commit,
            "CONNECT" => Self::Connect,
            "CONFLICT" => Self::Conflict,
            "CONSTRAINT" => Self::Constraint,
            "CREATE" => Self::Create,
            "CONCURRENTLY" => Self::Concurrently,
            "CROSS" => Self::Cross,
            "CURRENT" => Self::Current,
            "CURRENT_DATE" => Self::CurrentDate,
            "CURRENT_TIME" => Self::CurrentTime,
            "CURRENT_TIMESTAMP" => Self::CurrentTimestamp,
            "DATABASE" => Self::Database,
            "DATE" => Self::Date,
            "DAY" => Self::Day,
            "DEFAULT" => Self::Default,
            "DEFERRABLE" => Self::Deferrable,
            "DEFERRED" => Self::Deferred,
            "DELETE" => Self::Delete,
            "DENSE_RANK" => Self::DenseRank,
            "DESC" => Self::Desc,
            "DISTINCT" => Self::Distinct,
            "DO" => Self::Do,
            "DOUBLE" => Self::Double,
            "DROP" => Self::Drop,
            "EACH" => Self::Each,
            "ELSE" => Self::Else,
            "END" => Self::End,
            "ESCAPE" => Self::Escape,
            "EXCEPT" => Self::Except,
            "EXECUTE" => Self::Execute,
            "EXISTS" => Self::Exists,
            "EXPLAIN" => Self::Explain,
            "FALSE" => Self::False,
            "FETCH" => Self::Fetch,
            "FILTER" => Self::Filter,
            "FOLLOWING" => Self::Following,
            "FIRST" => Self::First,
            "FIRST_VALUE" => Self::FirstValue,
            "FLOAT" => Self::Float,
            "FOR" => Self::For,
            "FOREIGN" => Self::Foreign,
            "FROM" => Self::From,
            "FULL" => Self::Full,
            "GENERATED" => Self::Generated,
            "GRANT" => Self::Grant,
            "GROUP" => Self::Group,
            "HAVING" => Self::Having,
            "HOUR" => Self::Hour,
            "IF" => Self::If,
            "IN" => Self::In,
            "INDEX" => Self::Index,
            "INNER" => Self::Inner,
            "INSERT" => Self::Insert,
            "INTEGER" | "INT" => Self::Integer,
            "INTERSECT" => Self::Intersect,
            "INTO" => Self::Into,
            "INTERVAL" => Self::Interval,
            "IS" => Self::Is,
            "ISOLATION" => Self::Isolation,
            "JOIN" => Self::Join,
            "JSON" => Self::Json,
            "KEY" => Self::Key,
            "LEVEL" => Self::Level,
            "LATERAL" => Self::Lateral,
            "MATCHED" => Self::Matched,
            "LAST" => Self::Last,
            "LAST_VALUE" => Self::LastValue,
            "LEADING" => Self::Leading,
            "LEFT" => Self::Left,
            "LIKE" => Self::Like,
            "LIMIT" => Self::Limit,
            "LOCAL" => Self::Local,
            "MERGE" => Self::Merge,
            "MINUTE" => Self::Minute,
            "MONTH" => Self::Month,
            "NATURAL" => Self::Natural,
            "NEW" => Self::New,
            "OLD" => Self::Old,
            "NO" => Self::No,
            "NOT" => Self::Not,
            "NULL" => Self::Null,
            "NULLS" => Self::Nulls,
            "OFFSET" => Self::Offset,
            "ON" => Self::On,
            "OF" => Self::Of,
            "ONLY" => Self::Only,
            "OR" => Self::Or,
            "ORDER" => Self::Order,
            "OUTER" => Self::Outer,
            "PRECEDING" => Self::Preceding,
            "OVER" => Self::Over,
            "PARTITION" => Self::Partition,
            "PASSWORD" => Self::Password,
            "PRIMARY" => Self::Primary,
            "PRECISION" => Self::Precision,
            "PRIVILEGES" => Self::Privileges,
            "PROCEDURE" => Self::Procedure,
            "RANGE" => Self::Range,
            "RANK" => Self::Rank,
            "RECURSIVE" => Self::Recursive,
            "REFERENCES" => Self::References,
            "RELEASE" => Self::Release,
            "RENAME" => Self::Rename,
            "REPLACE" => Self::Replace,
            "RETURNING" => Self::Returning,
            "RESTRICT" => Self::Restrict,
            "REVOKE" => Self::Revoke,
            "ROLE" => Self::Role,
            "RIGHT" => Self::Right,
            "ROLLBACK" => Self::Rollback,
            "ROW" => Self::Row,
            "ROW_NUMBER" => Self::RowNumber,
            "CURRENT_ROW" => Self::CurrentRow,
            "ROWS" => Self::Rows,
            "SAVEPOINT" => Self::Savepoint,
            "SCHEMA" => Self::Schema,
            "SELECT" => Self::Select,
            "SET" => Self::Set,
            "SOME" => Self::Some,
            "START" => Self::Start,
            "STATEMENT" => Self::Statement,
            "TABLE" => Self::Table,
            "THEN" => Self::Then,
            "TIME" => Self::Time,
            "TIMESTAMP" => Self::Timestamp,
            "TO" => Self::To,
            "TRAILING" => Self::Trailing,
            "TRIGGER" => Self::Trigger,
            "TRUE" => Self::True,
            "TRUNCATE" => Self::Truncate,
            "UNBOUNDED" => Self::Unbounded,
            "UNION" => Self::Union,
            "UNIQUE" => Self::Unique,
            "UPDATE" => Self::Update,
            "USER" => Self::User,
            "USING" => Self::Using,
            "USAGE" => Self::Usage,
            "VALUES" => Self::Values,
            "VERBOSE" => Self::Verbose,
            "VARCHAR" => Self::Varchar,
            "VIEW" => Self::View,
            "WHEN" => Self::When,
            "WHERE" => Self::Where,
            "WITH" => Self::With,
            "WINDOW" => Self::Window,
            "WITH TIME ZONE" => Self::WithTimezone,
            "WITHOUT" => Self::Without,
            "YEAR" => Self::Year,
            "ZONE" => Self::Zone,
            "CHAIN" => Self::Chain,
            "ADD" => Self::Add,
            "BIGINT" => Self::BigInt,
            "CHAR" | "CHARACTER" => Self::Char,
            "DECIMAL" | "NUMERIC" => Self::Decimal,
            "LAG" => Self::Lag,
            "LEAD" => Self::Lead,
            "REAL" => Self::Real,
            "SMALLINT" => Self::SmallInt,
            "TEXT" => Self::Text,
            "TRANSACTION" => Self::Transaction,
            "READ" => Self::Read,
            "WRITE" => Self::Write,
            "UNCOMMITTED" => Self::Uncommitted,
            "COMMITTED" => Self::Committed,
            "REPEATABLE" => Self::Repeatable,
            "SERIALIZABLE" => Self::Serializable,
            "SEQUENCE" => Self::Sequence,
            "FUNCTION" => Self::Function,
            "OPTION" => Self::Option,
            "UNKNOWN" => Self::Unknown,
            "UUID" => Self::Uuid,
            "VARBINARY" => Self::Varbinary,
            _ => return None,
        })
    }
}

/// Operators emitted by the lexer.  `AND`, `OR`, and `NOT` remain keywords so
/// that the Pratt parser can give them their SQL precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Operator {
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Concat,
    BitAnd,
    BitOr,
    BitXor,
    Cast,
    Assignment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Punctuation {
    Comma,
    Dot,
    Semicolon,
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Parameter {
    Anonymous,
    Positional(u32),
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TokenKind {
    Keyword(Keyword),
    Identifier(String),
    QuotedIdentifier(String),
    StringLiteral(String),
    Number(String),
    Parameter(Parameter),
    Operator(Operator),
    Punctuation(Punctuation),
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    #[must_use]
    pub const fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexError(pub Diagnostic);

impl std::fmt::Display for LexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for LexError {}

impl LexError {
    #[must_use]
    pub const fn diagnostic(&self) -> &Diagnostic {
        &self.0
    }

    #[must_use]
    pub const fn state(&self) -> SqlState {
        self.0.state
    }

    #[must_use]
    pub const fn span(&self) -> Span {
        self.0.span
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.0.message
    }
}

/// A byte-oriented SQL lexer.  It never slices a UTF-8 string at a character
/// boundary and reports offsets in the original source.
pub struct Lexer<'a> {
    source: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    #[must_use]
    pub const fn new(source: &'a str) -> Self {
        Self { source, pos: 0 }
    }

    #[must_use]
    pub const fn position(&self) -> usize {
        self.pos
    }

    pub fn next_token(&mut self) -> Result<Token, LexError> {
        self.skip_space_and_comments()?;
        let start = self.pos;
        let Some(ch) = self.peek_char() else {
            return Ok(Token::new(TokenKind::Eof, Span::empty(self.pos)));
        };

        let token = match ch {
            '\'' => self.lex_string(start)?,
            '"' => self.lex_quoted_identifier(start)?,
            c if c.is_ascii_digit() || (c == '.' && self.peek_next_is_digit()) => {
                self.lex_number(start)?
            }
            c if is_identifier_start(c) => self.lex_word(start),
            '$' => self.lex_dollar_parameter(start)?,
            ':' => self.lex_colon(start)?,
            '?' => {
                self.bump_char();
                Token::new(
                    TokenKind::Parameter(Parameter::Anonymous),
                    Span::new(start, self.pos),
                )
            }
            ',' => self.single(Punctuation::Comma),
            '.' => self.single(Punctuation::Dot),
            ';' => self.single(Punctuation::Semicolon),
            '(' => self.single(Punctuation::LeftParen),
            ')' => self.single(Punctuation::RightParen),
            '[' => self.single(Punctuation::LeftBracket),
            ']' => self.single(Punctuation::RightBracket),
            '+' => self.operator(start, Operator::Plus),
            '-' => self.operator(start, Operator::Minus),
            '*' => self.operator(start, Operator::Star),
            '/' => self.operator(start, Operator::Slash),
            '%' => self.operator(start, Operator::Percent),
            '=' => self.operator(start, Operator::Equal),
            '!' => {
                self.bump_char();
                if self.consume_char('=') {
                    Token::new(
                        TokenKind::Operator(Operator::NotEqual),
                        Span::new(start, self.pos),
                    )
                } else {
                    return Err(self.error(
                        SqlState::InvalidToken,
                        start,
                        self.pos,
                        "expected '=' after '!'",
                    ));
                }
            }
            '<' => {
                self.bump_char();
                let op = if self.consume_char('=') {
                    Operator::LessEqual
                } else if self.consume_char('>') {
                    Operator::NotEqual
                } else {
                    Operator::Less
                };
                Token::new(TokenKind::Operator(op), Span::new(start, self.pos))
            }
            '>' => {
                self.bump_char();
                let op = if self.consume_char('=') {
                    Operator::GreaterEqual
                } else {
                    Operator::Greater
                };
                Token::new(TokenKind::Operator(op), Span::new(start, self.pos))
            }
            '|' => {
                self.bump_char();
                if self.consume_char('|') {
                    Token::new(
                        TokenKind::Operator(Operator::Concat),
                        Span::new(start, self.pos),
                    )
                } else {
                    Token::new(
                        TokenKind::Operator(Operator::BitOr),
                        Span::new(start, self.pos),
                    )
                }
            }
            '&' => self.operator(start, Operator::BitAnd),
            '^' => self.operator(start, Operator::BitXor),
            _ => {
                self.bump_char();
                return Err(self.error(
                    SqlState::InvalidToken,
                    start,
                    self.pos,
                    "unexpected character",
                ));
            }
        };
        Ok(token)
    }

    pub fn tokenize(mut self) -> Result<Vec<Token>, LexError> {
        let mut tokens = Vec::new();
        loop {
            let token = self.next_token()?;
            let eof = matches!(token.kind, TokenKind::Eof);
            tokens.push(token);
            if eof {
                return Ok(tokens);
            }
        }
    }

    fn skip_space_and_comments(&mut self) -> Result<(), LexError> {
        loop {
            while self.peek_char().is_some_and(char::is_whitespace) {
                self.bump_char();
            }
            if self.starts_with("--") {
                self.bump_char();
                self.bump_char();
                while let Some(ch) = self.peek_char() {
                    self.bump_char();
                    if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            if self.starts_with("/*") {
                let start = self.pos;
                self.bump_char();
                self.bump_char();
                let mut depth = 1usize;
                while depth > 0 {
                    if self.pos >= self.source.len() {
                        return Err(self.error(
                            SqlState::Unterminated,
                            start,
                            self.pos,
                            "unterminated block comment",
                        ));
                    }
                    if self.starts_with("/*") {
                        self.bump_char();
                        self.bump_char();
                        depth += 1;
                    } else if self.starts_with("*/") {
                        self.bump_char();
                        self.bump_char();
                        depth -= 1;
                    } else {
                        self.bump_char();
                    }
                }
                continue;
            }
            return Ok(());
        }
    }

    fn lex_string(&mut self, start: usize) -> Result<Token, LexError> {
        self.bump_char();
        let mut value = String::new();
        loop {
            let Some(ch) = self.peek_char() else {
                return Err(self.error(
                    SqlState::Unterminated,
                    start,
                    self.pos,
                    "unterminated string literal",
                ));
            };
            self.bump_char();
            if ch == '\'' {
                if self.consume_char('\'') {
                    value.push('\'');
                } else {
                    break;
                }
            } else {
                value.push(ch);
            }
        }
        Ok(Token::new(
            TokenKind::StringLiteral(value),
            Span::new(start, self.pos),
        ))
    }

    fn lex_quoted_identifier(&mut self, start: usize) -> Result<Token, LexError> {
        self.bump_char();
        let mut value = String::new();
        loop {
            let Some(ch) = self.peek_char() else {
                return Err(self.error(
                    SqlState::Unterminated,
                    start,
                    self.pos,
                    "unterminated quoted identifier",
                ));
            };
            self.bump_char();
            if ch == '"' {
                if self.consume_char('"') {
                    value.push('"');
                } else {
                    break;
                }
            } else {
                value.push(ch);
            }
        }
        Ok(Token::new(
            TokenKind::QuotedIdentifier(value),
            Span::new(start, self.pos),
        ))
    }

    fn lex_number(&mut self, start: usize) -> Result<Token, LexError> {
        let mut saw_digits = false;
        while self.peek_char().is_some_and(|c| c.is_ascii_digit()) {
            saw_digits = true;
            self.bump_char();
        }
        if self.consume_char('.') {
            while self.peek_char().is_some_and(|c| c.is_ascii_digit()) {
                saw_digits = true;
                self.bump_char();
            }
        }
        if !saw_digits {
            return Err(self.error(
                SqlState::InvalidNumber,
                start,
                self.pos,
                "numeric literal requires digits",
            ));
        }
        if self.peek_char().is_some_and(|c| c == 'e' || c == 'E') {
            self.bump_char();
            if self.peek_char().is_some_and(|c| c == '+' || c == '-') {
                self.bump_char();
            }
            let exponent_start = self.pos;
            while self.peek_char().is_some_and(|c| c.is_ascii_digit()) {
                self.bump_char();
            }
            if self.pos == exponent_start {
                return Err(self.error(
                    SqlState::InvalidNumber,
                    start,
                    self.pos,
                    "exponent requires digits",
                ));
            }
        }
        Ok(Token::new(
            TokenKind::Number(self.source[start..self.pos].to_owned()),
            Span::new(start, self.pos),
        ))
    }

    fn lex_word(&mut self, start: usize) -> Token {
        while self.peek_char().is_some_and(is_identifier_continue) {
            self.bump_char();
        }
        let raw = &self.source[start..self.pos];
        let canonical = raw.to_uppercase();
        let kind = Keyword::from_ascii(&canonical)
            .map_or_else(|| TokenKind::Identifier(canonical), TokenKind::Keyword);
        Token::new(kind, Span::new(start, self.pos))
    }

    fn lex_dollar_parameter(&mut self, start: usize) -> Result<Token, LexError> {
        self.bump_char();
        let digits_start = self.pos;
        while self.peek_char().is_some_and(|c| c.is_ascii_digit()) {
            self.bump_char();
        }
        if self.pos == digits_start {
            return Err(self.error(
                SqlState::InvalidToken,
                start,
                self.pos,
                "expected parameter number after '$'",
            ));
        }
        let number = self.source[digits_start..self.pos]
            .parse::<u32>()
            .map_err(|_| {
                self.error(
                    SqlState::InvalidNumber,
                    start,
                    self.pos,
                    "parameter number is too large",
                )
            })?;
        Ok(Token::new(
            TokenKind::Parameter(Parameter::Positional(number)),
            Span::new(start, self.pos),
        ))
    }

    fn lex_colon(&mut self, start: usize) -> Result<Token, LexError> {
        self.bump_char();
        if self.consume_char(':') {
            return Ok(Token::new(
                TokenKind::Operator(Operator::Cast),
                Span::new(start, self.pos),
            ));
        }
        if self.peek_char().is_some_and(is_identifier_start) {
            let name_start = self.pos;
            while self.peek_char().is_some_and(is_identifier_continue) {
                self.bump_char();
            }
            return Ok(Token::new(
                TokenKind::Parameter(Parameter::Named(
                    self.source[name_start..self.pos].to_uppercase(),
                )),
                Span::new(start, self.pos),
            ));
        }
        if self.consume_char('=') {
            return Ok(Token::new(
                TokenKind::Operator(Operator::Assignment),
                Span::new(start, self.pos),
            ));
        }
        Err(self.error(
            SqlState::InvalidToken,
            start,
            self.pos,
            "expected parameter name or ':' after ':'",
        ))
    }

    fn single(&mut self, punctuation: Punctuation) -> Token {
        let start = self.pos;
        self.bump_char();
        Token::new(
            TokenKind::Punctuation(punctuation),
            Span::new(start, self.pos),
        )
    }

    fn operator(&mut self, start: usize, operator: Operator) -> Token {
        self.bump_char();
        Token::new(TokenKind::Operator(operator), Span::new(start, self.pos))
    }

    fn error(&self, state: SqlState, start: usize, end: usize, message: &str) -> LexError {
        LexError(Diagnostic::new(state, Span::new(start, end), message))
    }

    fn starts_with(&self, value: &str) -> bool {
        self.source[self.pos..].starts_with(value)
    }

    fn peek_char(&self) -> Option<char> {
        self.source[self.pos..].chars().next()
    }

    fn peek_next_is_digit(&self) -> bool {
        let mut chars = self.source[self.pos..].chars();
        chars.next();
        chars.next().is_some_and(|c| c.is_ascii_digit())
    }

    fn bump_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn consume_char(&mut self, expected: char) -> bool {
        if self.peek_char() == Some(expected) {
            self.bump_char();
            true
        } else {
            false
        }
    }
}

fn is_identifier_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic() || (!ch.is_ascii() && ch.is_alphabetic())
}

fn is_identifier_continue(ch: char) -> bool {
    is_identifier_start(ch) || ch.is_ascii_digit() || (!ch.is_ascii() && ch.is_numeric())
}

/// Lex a complete SQL string and append an EOF token.
pub fn lex(source: &str) -> Result<Vec<Token>, LexError> {
    Lexer::new(source).tokenize()
}

/// Alias for [`lex`] used by callers that prefer the terminology of a
/// complete tokenization pass.
pub fn tokenize(source: &str) -> Result<Vec<Token>, LexError> {
    lex(source)
}
