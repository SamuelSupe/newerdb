//! The SQL front end used by NewerDB.
//!
//! The crate deliberately contains its own lexer and parser.  It accepts a
//! useful ANSI SQL subset and keeps syntax errors at the source level so that
//! callers can report a SQLSTATE and a byte range without guessing where the
//! failure occurred.  Name resolution, type checking, privilege checks, and
//! execution are intentionally left to the binder/engine.

#![allow(
    clippy::doc_markdown,
    clippy::if_same_then_else,
    clippy::large_enum_variant,
    clippy::match_same_arms,
    clippy::too_many_lines,
    clippy::unused_self,
    clippy::wildcard_imports
)]

mod ast;
mod lexer;
mod parser;

pub use ast::*;
pub use lexer::{
    Keyword, LexError, Lexer, Operator, Parameter, Punctuation, Token, TokenKind, lex, tokenize,
};
pub use parser::{ParseError, Parser, parse, parse_one, parse_sql};

/// A half-open byte range in the original UTF-8 SQL source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    #[must_use]
    pub const fn empty(at: usize) -> Self {
        Self { start: at, end: at }
    }

    #[must_use]
    pub const fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// SQLSTATEs emitted by the front end.  The values are stable and can be
/// passed directly to a wire protocol or a client error object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SqlState {
    /// Invalid or incomplete SQL grammar.
    SyntaxError,
    /// A token cannot be represented by the SQL lexical grammar.
    InvalidToken,
    /// A numeric literal has an invalid shape.
    InvalidNumber,
    /// A quoted string, identifier, or comment was not terminated.
    Unterminated,
    /// The grammar is known but intentionally outside this front end.
    FeatureNotSupported,
    /// Parser recursion exceeded the bounded statement-complexity budget.
    StatementTooComplex,
}

impl SqlState {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::SyntaxError => "42601",
            Self::InvalidToken => "42601",
            Self::InvalidNumber => "22P02",
            Self::Unterminated => "42601",
            Self::FeatureNotSupported => "0A000",
            Self::StatementTooComplex => "54001",
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.code()
    }
}

impl std::fmt::Display for SqlState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// A source-located diagnostic shared by lexing and parsing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Diagnostic {
    pub state: SqlState,
    pub span: Span,
    pub message: String,
}

impl Diagnostic {
    #[must_use]
    pub fn new(state: SqlState, span: Span, message: impl Into<String>) -> Self {
        Self {
            state,
            span,
            message: message.into(),
        }
    }

    #[must_use]
    pub const fn sqlstate(&self) -> &'static str {
        self.state.code()
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} at {}..{}: {}",
            self.state.code(),
            self.span.start,
            self.span.end,
            self.message
        )
    }
}

impl std::error::Error for Diagnostic {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexer_preserves_quoted_names_and_canonicalizes_unquoted_names() {
        let tokens =
            lex("select Foo, \"MiXeD\" from t -- trailing\n where id = $2 and name = :who")
                .expect("valid SQL");
        assert!(matches!(
            tokens[0].kind,
            TokenKind::Keyword(lexer::Keyword::Select)
        ));
        assert!(matches!(&tokens[1].kind, TokenKind::Identifier(value) if value == "FOO"));
        assert!(matches!(&tokens[3].kind, TokenKind::QuotedIdentifier(value) if value == "MiXeD"));
        assert!(
            tokens
                .iter()
                .any(|token| matches!(&token.kind, TokenKind::Parameter(Parameter::Positional(2))))
        );
        assert!(tokens.iter().any(|token| matches!(&token.kind, TokenKind::Parameter(Parameter::Named(value)) if value == "WHO")));
    }

    #[test]
    fn parser_builds_join_group_window_and_set_query() {
        let query = parse_one("SELECT t.id, ROW_NUMBER() OVER (PARTITION BY t.kind ORDER BY t.id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) AS rn FROM t LEFT JOIN u ON t.id = u.id WHERE t.id > 1 GROUP BY t.id, t.kind HAVING COUNT(*) > 0 UNION ALL SELECT id, 0 FROM v ORDER BY id DESC LIMIT 5 OFFSET 1").expect("query should parse");
        let StatementKind::Select(query) = query.kind else {
            panic!("expected SELECT")
        };
        assert!(matches!(
            query.body,
            QueryBody::SetOperation { all: true, .. }
        ));
        assert_eq!(query.order_by.len(), 1);
        assert!(query.limit.is_some());
    }

    #[test]
    fn parser_handles_scalar_and_predicate_subqueries() {
        let statement = parse_one("SELECT id, (SELECT MAX(score) FROM scores WHERE scores.user_id = users.id) AS best FROM users WHERE id IN (SELECT user_id FROM scores WHERE score > 10)").expect("subqueries should parse");
        let StatementKind::Select(query) = statement.kind else {
            panic!("expected SELECT");
        };
        let QueryBody::Select(core) = query.body else {
            panic!("expected SELECT body");
        };
        assert!(core.where_clause.is_some());
    }

    #[test]
    fn parser_handles_qualified_wildcards() {
        let statement =
            parse_one("SELECT users.* FROM users").expect("qualified wildcard should parse");
        let StatementKind::Select(query) = statement.kind else {
            panic!("expected SELECT");
        };
        let QueryBody::Select(core) = query.body else {
            panic!("expected SELECT body");
        };
        assert!(matches!(
            core.projection[0],
            SelectItem::Wildcard {
                qualifier: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn parser_builds_trigger_and_dml_returning() {
        let statements = parse("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT); CREATE TRIGGER set_name BEFORE INSERT ON users FOR EACH ROW WHEN (NEW.id > 0) BEGIN ATOMIC SET NEW.name = 'new'; END; INSERT INTO users (id, name) VALUES (1, 'a') RETURNING id, name").expect("DDL, trigger, and DML should parse");
        assert_eq!(statements.len(), 3);
        assert!(matches!(
            statements[1].kind,
            StatementKind::CreateTrigger(_)
        ));
        let StatementKind::Insert(insert) = &statements[2].kind else {
            panic!("expected INSERT")
        };
        assert_eq!(insert.returning.len(), 2);
    }

    #[test]
    fn parser_reports_sqlstate_and_byte_span() {
        let error = parse_one("SELECT (1").expect_err("missing right parenthesis");
        assert_eq!(error.0.state, SqlState::SyntaxError);
        assert!(error.0.span.start <= error.0.span.end);
        assert_eq!(error.0.state.code(), "42601");
    }

    #[test]
    fn parser_accepts_statement_family() {
        let statements = [
            "CREATE DATABASE IF NOT EXISTS app",
            "DROP DATABASE IF EXISTS app CASCADE",
            "CREATE SCHEMA IF NOT EXISTS core AUTHORIZATION owner",
            "DROP SCHEMA core",
            "CREATE TABLE IF NOT EXISTS core.items (id BIGINT PRIMARY KEY, amount DECIMAL(12, 2), payload JSON NOT NULL)",
            "ALTER TABLE core.items ADD COLUMN note VARCHAR(40)",
            "ALTER TABLE core.items DROP COLUMN note",
            "CREATE UNIQUE INDEX item_id ON core.items (id DESC)",
            "DROP INDEX item_id",
            "CREATE VIEW item_view AS SELECT id FROM core.items",
            "DROP VIEW item_view",
            "INSERT INTO core.items (id, amount) VALUES (1, 2.5) RETURNING id",
            "UPDATE core.items SET amount = amount + 1 WHERE id = 1 RETURNING id",
            "DELETE FROM core.items WHERE id = 1 RETURNING id",
            "MERGE INTO core.items AS target USING core.incoming AS source ON target.id = source.id WHEN MATCHED THEN UPDATE SET amount = source.amount WHEN NOT MATCHED THEN INSERT (id, amount) VALUES (source.id, source.amount)",
            "BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY",
            "COMMIT AND CHAIN",
            "ROLLBACK TO SAVEPOINT s",
            "SAVEPOINT s",
            "RELEASE SAVEPOINT s",
            "GRANT SELECT, INSERT ON TABLE core.items TO app_user WITH GRANT OPTION",
            "REVOKE INSERT ON TABLE core.items FROM app_user CASCADE",
            "ANALYZE core.items (id)",
            "EXPLAIN ANALYZE SELECT id FROM core.items",
        ];
        for sql in statements {
            parse_one(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        }
    }

    #[test]
    fn parser_builds_user_role_and_privilege_rbac_statements() {
        let statements = parse(
            "CREATE USER IF NOT EXISTS app_user PASSWORD 'long-password-123'; \
             DROP USER IF EXISTS app_user; \
             CREATE ROLE IF NOT EXISTS app_role; \
             DROP ROLE IF EXISTS app_role; \
             GRANT CONNECT ON DATABASE newerdb TO app_role; \
             GRANT ALL PRIVILEGES ON TABLE public.items TO app_role WITH GRANT OPTION; \
             REVOKE SELECT ON TABLE public.items FROM app_role CASCADE; \
             GRANT app_role TO app_user; \
             REVOKE app_role FROM app_user",
        )
        .expect("user, role, and privilege statements should parse");
        assert_eq!(statements.len(), 9);

        let StatementKind::CreateUser(create) = &statements[0].kind else {
            panic!("expected CREATE USER")
        };
        assert!(create.if_not_exists);
        assert_eq!(create.name.value, "APP_USER");
        assert_eq!(create.password, "long-password-123");

        let StatementKind::DropUser(drop) = &statements[1].kind else {
            panic!("expected DROP USER")
        };
        assert!(drop.if_exists);
        assert_eq!(drop.name.value, "APP_USER");

        let StatementKind::CreateRole(create) = &statements[2].kind else {
            panic!("expected CREATE ROLE")
        };
        assert!(create.if_not_exists);
        assert_eq!(create.name.value, "APP_ROLE");

        let StatementKind::DropRole(drop) = &statements[3].kind else {
            panic!("expected DROP ROLE")
        };
        assert!(drop.if_exists);
        assert_eq!(drop.name.value, "APP_ROLE");

        let StatementKind::Grant(connect) = &statements[4].kind else {
            panic!("expected database privilege GRANT")
        };
        assert_eq!(connect.privileges, vec![Privilege::Connect]);
        assert!(matches!(connect.object, GrantObject::Database(_)));

        let StatementKind::Grant(all) = &statements[5].kind else {
            panic!("expected table privilege GRANT")
        };
        assert_eq!(all.privileges, vec![Privilege::All]);
        assert!(all.with_grant_option);
        assert!(matches!(all.object, GrantObject::Table(_)));

        let StatementKind::Revoke(revoke) = &statements[6].kind else {
            panic!("expected table privilege REVOKE")
        };
        assert_eq!(revoke.privileges, vec![Privilege::Select]);
        assert!(revoke.cascade);

        let StatementKind::GrantRole(grant) = &statements[7].kind else {
            panic!("expected role GRANT")
        };
        assert_eq!(grant.roles[0].value, "APP_ROLE");
        assert_eq!(grant.grantees[0].value, "APP_USER");

        let StatementKind::RevokeRole(revoke) = &statements[8].kind else {
            panic!("expected role REVOKE")
        };
        assert_eq!(revoke.roles[0].value, "APP_ROLE");
        assert_eq!(revoke.grantees[0].value, "APP_USER");
    }

    #[test]
    fn deterministic_sql_fuzz_corpus_never_panics() {
        let seeds = [
            "",
            "   -- comment only\n",
            "/* outer /* nested */ comment */ SELECT 1",
            "SELECT 'O''Reilly', \"Mixed\"\"Name\" FROM t",
            "SELECT .5, 1., 1e2, 0xFF, -42 FROM numbers",
            "SELECT (((((id))))) FROM t WHERE id = $1 AND name = :who",
            "SELECT 'unterminated",
            "SELECT \"unterminated",
            "/* unterminated",
            "SELECT @, #, \\0, !, &&, ||, <<, >>",
            "INSERT INTO t VALUES (1, '中', '😀') /* trailing */",
            "WITH x AS (SELECT 1) SELECT * FROM x",
        ];
        for sql in seeds {
            assert_sql_frontend_does_not_panic(sql);
        }

        let fragments = [
            "SELECT",
            "FROM",
            "WHERE",
            "AND",
            "OR",
            "NOT",
            "NULL",
            "TRUE",
            "FALSE",
            "id",
            "name",
            "用户",
            "é",
            "😀",
            "'x'",
            "'O''Reilly'",
            "\"quoted\"",
            "1",
            "0",
            "42",
            ".5",
            "1.",
            "1e2",
            "$1",
            ":name",
            "?",
            "(",
            ")",
            ",",
            ";",
            "+",
            "-",
            "*",
            "/",
            "=",
            "<",
            ">",
            "-- note\n",
            "/* c */",
            "/* a /* b */ c */",
            "\0",
        ];
        let mut rng = SqlCorpusRng::new(0x51_0F_22);
        for _ in 0..256 {
            let fragment_count = 1 + usize::from(rng.next_u8() % 20);
            let mut sql = String::new();
            for _ in 0..fragment_count {
                let fragment = fragments[usize::from(rng.next_u8()) % fragments.len()];
                sql.push_str(fragment);
                if rng.next_u8() & 1 == 0 {
                    sql.push(' ');
                }
            }
            assert_sql_frontend_does_not_panic(&sql);
        }
    }

    #[test]
    fn valid_sql_corpus_parses_to_stable_ast() {
        let statements = [
            "SELECT 1",
            "SELECT id, name FROM users WHERE id = 1 ORDER BY id DESC LIMIT 5 OFFSET 1",
            "CREATE TABLE users (id BIGINT PRIMARY KEY, name TEXT NOT NULL)",
            "INSERT INTO users (id, name) VALUES (1, 'Ada') RETURNING id, name",
            "UPDATE users SET name = 'Grace' WHERE id = 1 RETURNING id",
            "DELETE FROM users WHERE id = 1 RETURNING id",
            "SELECT 'O''Reilly', \"Mixed\"\"Name\" FROM users",
            "SELECT /* nested /* comment */ still */ id FROM users",
            "SELECT $1, :name, ?",
        ];
        for sql in statements {
            let first = parse(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
            let second = parse(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
            assert_eq!(first, second, "parsing should be deterministic for {sql}");
        }
    }

    fn assert_sql_frontend_does_not_panic(sql: &str) {
        let evaluated =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (lex(sql), parse(sql))))
                .unwrap_or_else(|_| panic!("SQL frontend panicked for input {sql:?}"));
        let (lexed, parsed) = evaluated;

        match &lexed {
            Ok(tokens) => {
                for token in tokens {
                    assert_valid_span(token.span, sql);
                }
            }
            Err(error) => assert_valid_span(error.span(), sql),
        }
        if let Err(error) = parsed {
            assert_valid_span(error.span(), sql);
        }
    }

    fn assert_valid_span(span: Span, source: &str) {
        assert!(span.start <= span.end);
        assert!(span.end <= source.len());
        assert!(source.is_char_boundary(span.start));
        assert!(source.is_char_boundary(span.end));
    }

    #[derive(Clone, Copy)]
    struct SqlCorpusRng(u64);

    impl SqlCorpusRng {
        const fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u64(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0
        }

        fn next_u8(&mut self) -> u8 {
            u8::try_from(self.next_u64() & u64::from(u8::MAX)).expect("masked value fits in u8")
        }
    }
}
