use crate::ast::*;
use crate::lexer::{Keyword, LexError, Operator, Punctuation, Token, TokenKind, lex};
use crate::{Diagnostic, Span, SqlState};

const MAX_PARSE_DEPTH: usize = 64;

/// A syntax error with a stable SQLSTATE and a byte range in the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub Diagnostic);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for ParseError {}

impl ParseError {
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

impl From<LexError> for ParseError {
    fn from(error: LexError) -> Self {
        Self(error.0)
    }
}

/// A recursive-descent SQL parser with a Pratt expression parser.
pub struct Parser {
    tokens: Vec<Token>,
    cursor: usize,
    recursion_depth: usize,
}

impl Parser {
    pub fn new(source: &str) -> Result<Self, ParseError> {
        Ok(Self {
            tokens: lex(source)?,
            cursor: 0,
            recursion_depth: 0,
        })
    }

    /// Parse all statements without first spelling out the constructor.
    pub fn parse_sql(source: &str) -> Result<Vec<Statement>, ParseError> {
        Self::new(source)?.parse()
    }

    /// Parse exactly one statement without first spelling out the constructor.
    pub fn parse_one_sql(source: &str) -> Result<Statement, ParseError> {
        Self::new(source)?.parse_one()
    }

    /// Parse all semicolon-separated statements in the source.
    pub fn parse(&mut self) -> Result<Vec<Statement>, ParseError> {
        let mut statements = Vec::new();
        while !self.at_eof() {
            while self.consume_punctuation(Punctuation::Semicolon).is_some() {}
            if self.at_eof() {
                break;
            }
            statements.push(self.parse_statement()?);
            if !self.at_eof() && self.consume_punctuation(Punctuation::Semicolon).is_none() {
                return Err(self.error_here("expected ';' or end of input"));
            }
        }
        Ok(statements)
    }

    /// Parse exactly one statement, allowing one optional trailing semicolon.
    pub fn parse_one(&mut self) -> Result<Statement, ParseError> {
        while self.consume_punctuation(Punctuation::Semicolon).is_some() {}
        let statement = self.parse_statement()?;
        self.consume_punctuation(Punctuation::Semicolon);
        if !self.at_eof() {
            return Err(self.error_here("expected end of input after statement"));
        }
        Ok(statement)
    }

    fn parse_statement(&mut self) -> Result<Statement, ParseError> {
        self.with_recursion(Self::parse_statement_inner)
    }

    fn parse_statement_inner(&mut self) -> Result<Statement, ParseError> {
        let start = self.current().span.start;
        let kind = match self.current_keyword() {
            Some(Keyword::Create) => self.parse_create()?,
            Some(Keyword::Drop) => self.parse_drop()?,
            Some(Keyword::Alter) => StatementKind::AlterTable(self.parse_alter_table()?),
            Some(Keyword::Select | Keyword::With) => StatementKind::Select(self.parse_query()?),
            Some(Keyword::Insert) => StatementKind::Insert(self.parse_insert()?),
            Some(Keyword::Update) => StatementKind::Update(self.parse_update()?),
            Some(Keyword::Delete) => StatementKind::Delete(self.parse_delete()?),
            Some(Keyword::Merge) => StatementKind::Merge(self.parse_merge()?),
            Some(Keyword::Begin | Keyword::Start) => StatementKind::Begin(self.parse_begin()?),
            Some(Keyword::Commit) => StatementKind::Commit(self.parse_commit()?),
            Some(Keyword::Rollback) => StatementKind::Rollback(self.parse_rollback()?),
            Some(Keyword::Savepoint) => StatementKind::Savepoint(self.parse_savepoint()?),
            Some(Keyword::Release) => StatementKind::Release(self.parse_release()?),
            Some(Keyword::Grant) => self.parse_grant_kind()?,
            Some(Keyword::Revoke) => self.parse_revoke_kind()?,
            Some(Keyword::Analyze) => StatementKind::Analyze(self.parse_analyze()?),
            Some(Keyword::Explain) => StatementKind::Explain(self.parse_explain()?),
            Some(_) => return Err(self.error_here("expected a SQL statement")),
            None => return Err(self.error_here("expected a SQL statement")),
        };
        let end = self.previous_end().max(start);
        Ok(Statement {
            kind,
            span: Span::new(start, end),
        })
    }

    fn parse_create(&mut self) -> Result<StatementKind, ParseError> {
        self.expect_keyword(Keyword::Create)?;
        let or_replace = self.consume_keyword(Keyword::Or).is_some();
        if or_replace {
            self.expect_keyword(Keyword::Replace)?;
            if !self.at_keyword(Keyword::View) {
                return Err(self.feature_at(
                    self.previous_span(),
                    "OR REPLACE is supported only for views",
                ));
            }
        }
        match self.current_keyword() {
            Some(Keyword::Database) => {
                self.bump();
                let if_not_exists = self.parse_if_not_exists();
                let name = self.expect_ident()?;
                Ok(StatementKind::CreateDatabase(CreateDatabase {
                    name,
                    if_not_exists,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::User) => {
                self.bump();
                let if_not_exists = self.parse_if_not_exists();
                let name = self.expect_ident()?;
                self.expect_keyword(Keyword::Password)?;
                let password = self.expect_string_literal()?;
                Ok(StatementKind::CreateUser(CreateUser {
                    name,
                    password,
                    if_not_exists,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::Role) => {
                self.bump();
                let if_not_exists = self.parse_if_not_exists();
                let name = self.expect_ident()?;
                Ok(StatementKind::CreateRole(CreateRole {
                    name,
                    if_not_exists,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::Schema) => {
                self.bump();
                let if_not_exists = self.parse_if_not_exists();
                let name = self.expect_ident()?;
                let authorization = if self.consume_keyword(Keyword::Authorization).is_some() {
                    Some(self.expect_ident()?)
                } else {
                    None
                };
                Ok(StatementKind::CreateSchema(CreateSchema {
                    name,
                    if_not_exists,
                    authorization,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::Table) => {
                self.bump();
                let if_not_exists = self.parse_if_not_exists();
                Ok(StatementKind::CreateTable(
                    self.parse_create_table(if_not_exists)?,
                ))
            }
            Some(Keyword::Unique) => {
                self.bump();
                self.expect_keyword(Keyword::Index)?;
                let if_not_exists = self.parse_if_not_exists();
                Ok(StatementKind::CreateIndex(
                    self.parse_create_index(true, if_not_exists)?,
                ))
            }
            Some(Keyword::Index) => {
                self.bump();
                let if_not_exists = self.parse_if_not_exists();
                Ok(StatementKind::CreateIndex(
                    self.parse_create_index(false, if_not_exists)?,
                ))
            }
            Some(Keyword::View) => {
                self.bump();
                Ok(StatementKind::CreateView(
                    self.parse_create_view(or_replace)?,
                ))
            }
            Some(Keyword::Trigger) => {
                self.bump();
                Ok(StatementKind::CreateTrigger(self.parse_create_trigger()?))
            }
            _ => Err(self.error_here("unsupported CREATE object")),
        }
    }

    fn parse_drop(&mut self) -> Result<StatementKind, ParseError> {
        self.expect_keyword(Keyword::Drop)?;
        match self.current_keyword() {
            Some(Keyword::Database) => {
                self.bump();
                let if_exists = self.parse_if_exists();
                let name = self.expect_ident()?;
                let cascade = self.consume_keyword(Keyword::Cascade).is_some();
                Ok(StatementKind::DropDatabase(DropDatabase {
                    name,
                    if_exists,
                    cascade,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::User) => {
                self.bump();
                let if_exists = self.parse_if_exists();
                let name = self.expect_ident()?;
                Ok(StatementKind::DropUser(DropUser {
                    name,
                    if_exists,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::Role) => {
                self.bump();
                let if_exists = self.parse_if_exists();
                let name = self.expect_ident()?;
                Ok(StatementKind::DropRole(DropRole {
                    name,
                    if_exists,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::Schema) => {
                self.bump();
                let if_exists = self.parse_if_exists();
                let name = self.expect_ident()?;
                let cascade = self.consume_keyword(Keyword::Cascade).is_some();
                Ok(StatementKind::DropSchema(DropSchema {
                    name,
                    if_exists,
                    cascade,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::Table) => {
                self.bump();
                let if_exists = self.parse_if_exists();
                let name = self.parse_qualified_name()?;
                let cascade = self.consume_keyword(Keyword::Cascade).is_some();
                Ok(StatementKind::DropTable(DropTable {
                    name,
                    if_exists,
                    cascade,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::Index) => {
                self.bump();
                let concurrently = self.consume_keyword(Keyword::Concurrently).is_some();
                let if_exists = self.parse_if_exists();
                let name = self.parse_qualified_name()?;
                let cascade = self.consume_keyword(Keyword::Cascade).is_some();
                Ok(StatementKind::DropIndex(DropIndex {
                    name,
                    if_exists,
                    concurrently,
                    cascade,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::View) => {
                self.bump();
                let if_exists = self.parse_if_exists();
                let name = self.parse_qualified_name()?;
                let cascade = self.consume_keyword(Keyword::Cascade).is_some();
                Ok(StatementKind::DropView(DropView {
                    name,
                    if_exists,
                    cascade,
                    span: self.span_from_previous(),
                }))
            }
            Some(Keyword::Trigger) => {
                self.bump();
                let if_exists = self.parse_if_exists();
                let name = self.parse_qualified_name()?;
                let cascade = self.consume_keyword(Keyword::Cascade).is_some();
                Ok(StatementKind::DropTrigger(DropTrigger {
                    name,
                    if_exists,
                    cascade,
                    span: self.span_from_previous(),
                }))
            }
            _ => Err(self.error_here("unsupported DROP object")),
        }
    }

    fn parse_create_table(&mut self, if_not_exists: bool) -> Result<CreateTable, ParseError> {
        let start = self.previous_end();
        let name = self.parse_qualified_name()?;
        self.expect_punctuation(Punctuation::LeftParen)?;
        let mut columns = Vec::new();
        let mut constraints = Vec::new();
        while !self.at_punctuation(Punctuation::RightParen) {
            if self.starts_table_constraint() {
                constraints.push(self.parse_table_constraint()?);
            } else {
                columns.push(self.parse_column_def()?);
            }
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        self.expect_punctuation(Punctuation::RightParen)?;
        Ok(CreateTable {
            name,
            if_not_exists,
            columns,
            constraints,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_column_def(&mut self) -> Result<ColumnDef, ParseError> {
        let start = self.current().span.start;
        let name = self.expect_ident()?;
        let data_type = self.parse_data_type()?;
        let mut constraints = Vec::new();
        let mut default = None;
        loop {
            if self.consume_keyword(Keyword::Not).is_some() {
                self.expect_keyword(Keyword::Null)?;
                constraints.push(ColumnConstraint::NotNull);
            } else if self.consume_keyword(Keyword::Null).is_some() {
                constraints.push(ColumnConstraint::Null);
            } else if self.consume_keyword(Keyword::Unique).is_some() {
                constraints.push(ColumnConstraint::Unique);
            } else if self.consume_keyword(Keyword::Primary).is_some() {
                self.expect_keyword(Keyword::Key)?;
                constraints.push(ColumnConstraint::PrimaryKey);
            } else if self.consume_keyword(Keyword::Check).is_some() {
                constraints.push(ColumnConstraint::Check(self.parse_parenthesized_expr()?));
            } else if self.consume_keyword(Keyword::References).is_some() {
                let table = self.parse_qualified_name()?;
                let columns = if self.consume_punctuation(Punctuation::LeftParen).is_some() {
                    let values = self.parse_ident_list()?;
                    self.expect_punctuation(Punctuation::RightParen)?;
                    values
                } else {
                    Vec::new()
                };
                constraints.push(ColumnConstraint::References { table, columns });
            } else if self.consume_keyword(Keyword::Generated).is_some() {
                self.consume_keyword(Keyword::Always);
                self.expect_keyword(Keyword::As)?;
                constraints.push(ColumnConstraint::GeneratedAlwaysAs(
                    self.parse_parenthesized_expr()?,
                ));
            } else if self.consume_keyword(Keyword::Default).is_some() {
                default = Some(self.parse_expr(0)?);
            } else {
                break;
            }
        }
        Ok(ColumnDef {
            name,
            data_type,
            constraints,
            default,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_table_constraint(&mut self) -> Result<TableConstraint, ParseError> {
        let named = if self.consume_keyword(Keyword::Constraint).is_some() {
            Some(self.expect_ident()?)
        } else {
            None
        };
        let constraint = if self.consume_keyword(Keyword::Primary).is_some() {
            self.expect_keyword(Keyword::Key)?;
            TableConstraint::PrimaryKey {
                columns: self.parse_parenthesized_ident_list()?,
            }
        } else if self.consume_keyword(Keyword::Unique).is_some() {
            TableConstraint::Unique {
                columns: self.parse_parenthesized_ident_list()?,
            }
        } else if self.consume_keyword(Keyword::Foreign).is_some() {
            self.expect_keyword(Keyword::Key)?;
            let columns = self.parse_parenthesized_ident_list()?;
            self.expect_keyword(Keyword::References)?;
            let references = self.parse_qualified_name()?;
            let referenced_columns = self.parse_parenthesized_ident_list()?;
            let mut on_delete = ReferentialAction::Restrict;
            let mut on_update = ReferentialAction::Restrict;
            while self.consume_keyword(Keyword::On).is_some() {
                if self.consume_keyword(Keyword::Delete).is_some() {
                    on_delete = self.parse_referential_action()?;
                } else if self.consume_keyword(Keyword::Update).is_some() {
                    on_update = self.parse_referential_action()?;
                } else {
                    return Err(self.error_here("expected DELETE or UPDATE after ON"));
                }
            }
            TableConstraint::ForeignKey {
                columns,
                references,
                referenced_columns,
                on_delete,
                on_update,
            }
        } else if self.consume_keyword(Keyword::Check).is_some() {
            TableConstraint::Check(self.parse_parenthesized_expr()?)
        } else {
            return Err(
                self.error_here("expected PRIMARY KEY, UNIQUE, FOREIGN KEY, or CHECK constraint")
            );
        };
        Ok(
            named.map_or(constraint.clone(), |name| TableConstraint::Named {
                name,
                constraint: Box::new(constraint),
            }),
        )
    }

    fn parse_referential_action(&mut self) -> Result<ReferentialAction, ParseError> {
        if self.consume_keyword(Keyword::Restrict).is_some() {
            Ok(ReferentialAction::Restrict)
        } else if self.consume_keyword(Keyword::Cascade).is_some() {
            Ok(ReferentialAction::Cascade)
        } else if self.consume_keyword(Keyword::Set).is_some() {
            self.expect_keyword(Keyword::Null)?;
            Ok(ReferentialAction::SetNull)
        } else if self.consume_keyword(Keyword::No).is_some() {
            self.expect_keyword(Keyword::Action)?;
            Ok(ReferentialAction::Restrict)
        } else {
            Err(self.error_here("expected RESTRICT, CASCADE, SET NULL, or NO ACTION"))
        }
    }

    fn parse_create_index(
        &mut self,
        unique: bool,
        if_not_exists: bool,
    ) -> Result<CreateIndex, ParseError> {
        let start = self.previous_end();
        let concurrently = self.consume_keyword(Keyword::Concurrently).is_some();
        let name = self.parse_qualified_name()?;
        self.expect_keyword(Keyword::On)?;
        let table = self.parse_qualified_name()?;
        self.expect_punctuation(Punctuation::LeftParen)?;
        let mut keys = Vec::new();
        while !self.at_punctuation(Punctuation::RightParen) {
            let key_start = self.current().span.start;
            let expression = self.parse_expr(0)?;
            let direction = if self.consume_keyword(Keyword::Asc).is_some() {
                Some(OrderDirection::Asc)
            } else if self.consume_keyword(Keyword::Desc).is_some() {
                Some(OrderDirection::Desc)
            } else {
                None
            };
            keys.push(IndexKey {
                expression,
                direction,
                span: Span::new(key_start, self.previous_end()),
            });
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        self.expect_punctuation(Punctuation::RightParen)?;
        let predicate = if self.consume_keyword(Keyword::Where).is_some() {
            Some(self.parse_expr(0)?)
        } else {
            None
        };
        Ok(CreateIndex {
            name,
            table,
            unique,
            concurrently,
            if_not_exists,
            keys,
            predicate,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_create_view(&mut self, or_replace: bool) -> Result<CreateView, ParseError> {
        let start = self.previous_end();
        let name = self.parse_qualified_name()?;
        let columns = if self.consume_punctuation(Punctuation::LeftParen).is_some() {
            let values = self.parse_ident_list()?;
            self.expect_punctuation(Punctuation::RightParen)?;
            values
        } else {
            Vec::new()
        };
        self.expect_keyword(Keyword::As)?;
        let query = Box::new(self.parse_query()?);
        Ok(CreateView {
            name,
            or_replace,
            columns,
            query,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_create_trigger(&mut self) -> Result<CreateTrigger, ParseError> {
        let start = self.previous_end();
        let name = self.parse_qualified_name()?;
        let timing = if self.consume_keyword(Keyword::Before).is_some() {
            TriggerTiming::Before
        } else if self.consume_keyword(Keyword::After).is_some() {
            TriggerTiming::After
        } else {
            return Err(self.error_here("trigger requires BEFORE or AFTER"));
        };
        let mut events = Vec::new();
        loop {
            let event = if self.consume_keyword(Keyword::Insert).is_some() {
                TriggerEvent::Insert
            } else if self.consume_keyword(Keyword::Update).is_some() {
                let columns = if self.consume_keyword(Keyword::Of).is_some() {
                    self.parse_ident_list()?
                } else {
                    Vec::new()
                };
                TriggerEvent::Update { columns }
            } else if self.consume_keyword(Keyword::Delete).is_some() {
                TriggerEvent::Delete
            } else {
                return Err(self.error_here("expected INSERT, UPDATE, or DELETE trigger event"));
            };
            events.push(event);
            if self.consume_keyword(Keyword::Or).is_none() {
                break;
            }
        }
        self.expect_keyword(Keyword::On)?;
        let table = self.parse_qualified_name()?;
        let granularity = if self.consume_keyword(Keyword::For).is_some() {
            self.expect_keyword(Keyword::Each)?;
            if self.consume_keyword(Keyword::Row).is_some() {
                TriggerGranularity::Row
            } else {
                self.expect_keyword(Keyword::Statement)?;
                TriggerGranularity::Statement
            }
        } else {
            TriggerGranularity::Statement
        };
        let when = if self.consume_keyword(Keyword::When).is_some() {
            Some(self.parse_parenthesized_expr()?)
        } else {
            None
        };
        self.expect_keyword(Keyword::Begin)?;
        self.expect_keyword(Keyword::Atomic)?;
        let body_start = self.previous_end();
        let mut statements = Vec::new();
        while !self.at_keyword(Keyword::End) {
            if self.at_eof() {
                return Err(self.error_here("unterminated trigger body; expected END"));
            }
            statements.push(self.parse_trigger_statement()?);
            self.expect_punctuation(Punctuation::Semicolon)?;
        }
        self.expect_keyword(Keyword::End)?;
        Ok(CreateTrigger {
            name,
            timing,
            events,
            table,
            granularity,
            when,
            body: TriggerBody {
                statements,
                span: Span::new(body_start, self.previous_end()),
            },
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_trigger_statement(&mut self) -> Result<TriggerStatement, ParseError> {
        let start = self.current().span.start;
        if self.consume_keyword(Keyword::Set).is_some() {
            let target = self.expect_expression_ident()?;
            if target.value != "NEW" {
                return Err(self.error_at(target.span, "trigger SET target must be NEW"));
            }
            self.expect_punctuation(Punctuation::Dot)?;
            let column = self.expect_ident()?;
            if self.consume_operator(Operator::Assignment).is_none()
                && self.consume_operator(Operator::Equal).is_none()
            {
                return Err(self.error_here("expected '=' in trigger assignment"));
            }
            let value = self.parse_expr(0)?;
            return Ok(TriggerStatement::SetNew {
                column,
                value,
                span: Span::new(start, self.previous_end()),
            });
        }
        match self.current_keyword() {
            Some(Keyword::Insert) => Ok(TriggerStatement::Insert(self.parse_insert()?)),
            Some(Keyword::Update) => Ok(TriggerStatement::Update(self.parse_update()?)),
            Some(Keyword::Delete) => Ok(TriggerStatement::Delete(self.parse_delete()?)),
            _ => Err(self.error_here("trigger body supports SET NEW, INSERT, UPDATE, or DELETE")),
        }
    }

    fn parse_alter_table(&mut self) -> Result<AlterTable, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Alter)?;
        self.expect_keyword(Keyword::Table)?;
        let name = self.parse_qualified_name()?;
        let action = if self.consume_keyword(Keyword::Add).is_some() {
            if self.consume_keyword(Keyword::Column).is_some() {
                let if_not_exists = if self.consume_keyword(Keyword::If).is_some() {
                    self.expect_keyword(Keyword::Not)?;
                    self.expect_keyword(Keyword::Exists)?;
                    true
                } else {
                    false
                };
                AlterTableAction::AddColumn {
                    if_not_exists,
                    column: self.parse_column_def()?,
                }
            } else {
                AlterTableAction::AddConstraint(self.parse_table_constraint()?)
            }
        } else if self.consume_keyword(Keyword::Drop).is_some() {
            if self.consume_keyword(Keyword::Column).is_some() {
                let if_exists = if self.consume_keyword(Keyword::If).is_some() {
                    self.expect_keyword(Keyword::Exists)?;
                    true
                } else {
                    false
                };
                let column = self.expect_ident()?;
                let cascade = self.consume_keyword(Keyword::Cascade).is_some();
                AlterTableAction::DropColumn {
                    if_exists,
                    name: column,
                    cascade,
                }
            } else {
                self.expect_keyword(Keyword::Constraint)?;
                let if_exists = if self.consume_keyword(Keyword::If).is_some() {
                    self.expect_keyword(Keyword::Exists)?;
                    true
                } else {
                    false
                };
                let name = self.expect_ident()?;
                let cascade = self.consume_keyword(Keyword::Cascade).is_some();
                AlterTableAction::DropConstraint {
                    if_exists,
                    name,
                    cascade,
                }
            }
        } else if self.consume_keyword(Keyword::Rename).is_some() {
            if self.consume_keyword(Keyword::Column).is_some() {
                let old_name = self.expect_ident()?;
                self.expect_keyword(Keyword::To)?;
                AlterTableAction::RenameColumn {
                    old_name,
                    new_name: self.expect_ident()?,
                }
            } else {
                self.expect_keyword(Keyword::To)?;
                AlterTableAction::RenameTable {
                    new_name: self.expect_ident()?,
                }
            }
        } else {
            return Err(self.error_here("expected ADD, DROP, or RENAME after ALTER TABLE"));
        };
        Ok(AlterTable {
            name,
            action,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_data_type(&mut self) -> Result<DataType, ParseError> {
        let kind = match self.current_keyword() {
            Some(Keyword::Boolean) => {
                self.bump();
                DataType::Boolean
            }
            Some(Keyword::SmallInt) => {
                self.bump();
                DataType::SmallInt
            }
            Some(Keyword::Integer) => {
                self.bump();
                DataType::Integer
            }
            Some(Keyword::BigInt) => {
                self.bump();
                DataType::BigInt
            }
            Some(Keyword::Decimal) => {
                self.bump();
                let (precision, scale) = self.parse_precision_scale()?;
                DataType::Decimal { precision, scale }
            }
            Some(Keyword::Real) => {
                self.bump();
                DataType::Real
            }
            Some(Keyword::Double) => {
                self.bump();
                self.consume_keyword(Keyword::Precision);
                DataType::Double
            }
            Some(Keyword::Float) => {
                self.bump();
                let precision = self.parse_optional_length()?;
                DataType::Float { precision }
            }
            Some(Keyword::Char) => {
                self.bump();
                if self.current_is_identifier_named("VARYING") {
                    self.bump();
                    DataType::Varchar {
                        length: self.parse_optional_length()?.map(u32::from),
                    }
                } else {
                    DataType::Char {
                        length: self.parse_optional_length()?.map(u32::from),
                    }
                }
            }
            Some(Keyword::Varchar) => {
                self.bump();
                DataType::Varchar {
                    length: self.parse_optional_length()?.map(u32::from),
                }
            }
            Some(Keyword::Text) => {
                self.bump();
                DataType::Text
            }
            Some(Keyword::Binary) => {
                self.bump();
                DataType::Binary {
                    length: self.parse_optional_length()?.map(u32::from),
                }
            }
            Some(Keyword::Varbinary) => {
                self.bump();
                DataType::Varbinary {
                    length: self.parse_optional_length()?.map(u32::from),
                }
            }
            Some(Keyword::Date) => {
                self.bump();
                DataType::Date
            }
            Some(Keyword::Time) => {
                self.bump();
                DataType::Time {
                    with_time_zone: self.parse_time_zone_modifier()?,
                }
            }
            Some(Keyword::Timestamp) => {
                self.bump();
                DataType::Timestamp {
                    with_time_zone: self.parse_time_zone_modifier()?,
                }
            }
            Some(Keyword::Interval) => {
                self.bump();
                DataType::Interval
            }
            Some(Keyword::Uuid) => {
                self.bump();
                DataType::Uuid
            }
            Some(Keyword::Json) => {
                self.bump();
                DataType::Json
            }
            _ => return Err(self.error_here("expected SQL data type")),
        };
        Ok(kind)
    }

    fn parse_precision_scale(&mut self) -> Result<(Option<u16>, Option<u16>), ParseError> {
        if self.consume_punctuation(Punctuation::LeftParen).is_none() {
            return Ok((None, None));
        }
        let precision = self
            .expect_number()?
            .parse::<u16>()
            .map_err(|_| self.error_here("decimal precision is out of range"))?;
        let scale = if self.consume_punctuation(Punctuation::Comma).is_some() {
            Some(
                self.expect_number()?
                    .parse::<u16>()
                    .map_err(|_| self.error_here("decimal scale is out of range"))?,
            )
        } else {
            None
        };
        self.expect_punctuation(Punctuation::RightParen)?;
        Ok((Some(precision), scale))
    }

    fn parse_optional_length(&mut self) -> Result<Option<u16>, ParseError> {
        if self.consume_punctuation(Punctuation::LeftParen).is_none() {
            return Ok(None);
        }
        let number = self
            .expect_number()?
            .parse::<u16>()
            .map_err(|_| self.error_here("type length is out of range"))?;
        self.expect_punctuation(Punctuation::RightParen)?;
        Ok(Some(number))
    }

    fn parse_time_zone_modifier(&mut self) -> Result<bool, ParseError> {
        if self.consume_keyword(Keyword::With).is_some() {
            self.expect_keyword(Keyword::Time)?;
            self.expect_keyword(Keyword::Zone)?;
            Ok(true)
        } else if self.consume_keyword(Keyword::Without).is_some() {
            self.expect_keyword(Keyword::Time)?;
            self.expect_keyword(Keyword::Zone)?;
            Ok(false)
        } else {
            Ok(false)
        }
    }

    fn parse_query(&mut self) -> Result<Query, ParseError> {
        self.with_recursion(Self::parse_query_inner)
    }

    fn parse_query_inner(&mut self) -> Result<Query, ParseError> {
        let start = self.current().span.start;
        if self.consume_keyword(Keyword::With).is_some() {
            return Err(self.feature_at(
                self.previous_span(),
                "WITH common table expressions are not represented by this AST",
            ));
        }
        let mut left = self.parse_query_primary()?;
        loop {
            let op = if self.consume_keyword(Keyword::Union).is_some() {
                SetOperator::Union
            } else if self.consume_keyword(Keyword::Intersect).is_some() {
                SetOperator::Intersect
            } else if self.consume_keyword(Keyword::Except).is_some() {
                SetOperator::Except
            } else {
                break;
            };
            let all = self.consume_keyword(Keyword::All).is_some();
            let right = self.parse_query_primary()?;
            let span = Span::new(left.span.start, right.span.end);
            left = Query {
                body: QueryBody::SetOperation {
                    left: Box::new(left),
                    op,
                    all,
                    right: Box::new(right),
                },
                order_by: Vec::new(),
                limit: None,
                offset: None,
                span,
            };
        }
        let mut query = left;
        if self.consume_keyword(Keyword::Order).is_some() {
            self.expect_keyword(Keyword::By)?;
            query.order_by = self.parse_order_by_list()?;
        }
        if self.consume_keyword(Keyword::Limit).is_some() {
            query.limit = Some(self.parse_expr(0)?);
        }
        if self.consume_keyword(Keyword::Offset).is_some() {
            query.offset = Some(self.parse_expr(0)?);
        }
        query.span = Span::new(start, self.previous_end());
        Ok(query)
    }

    fn parse_query_primary(&mut self) -> Result<Query, ParseError> {
        if self.consume_punctuation(Punctuation::LeftParen).is_some() {
            let query = self.parse_query()?;
            self.expect_punctuation(Punctuation::RightParen)?;
            return Ok(query);
        }
        let core = self.parse_select_core()?;
        let span = core.span;
        Ok(Query {
            body: QueryBody::Select(core),
            order_by: Vec::new(),
            limit: None,
            offset: None,
            span,
        })
    }

    fn parse_select_core(&mut self) -> Result<SelectCore, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Select)?;
        let distinct = self.consume_keyword(Keyword::Distinct).is_some();
        let mut projection = Vec::new();
        loop {
            projection.push(self.parse_select_item()?);
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        let mut from = Vec::new();
        if self.consume_keyword(Keyword::From).is_some() {
            loop {
                from.push(self.parse_table_ref()?);
                if self.consume_punctuation(Punctuation::Comma).is_none() {
                    break;
                }
            }
        }
        let where_clause = if self.consume_keyword(Keyword::Where).is_some() {
            Some(self.parse_expr(0)?)
        } else {
            None
        };
        let group_by = if self.consume_keyword(Keyword::Group).is_some() {
            self.expect_keyword(Keyword::By)?;
            self.parse_expr_list_until_clause()?
        } else {
            Vec::new()
        };
        let having = if self.consume_keyword(Keyword::Having).is_some() {
            Some(self.parse_expr(0)?)
        } else {
            None
        };
        Ok(SelectCore {
            distinct,
            projection,
            from,
            where_clause,
            group_by,
            having,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_select_item(&mut self) -> Result<SelectItem, ParseError> {
        if self.consume_operator(Operator::Star).is_some() {
            return Ok(SelectItem::Wildcard {
                qualifier: None,
                span: self.previous_span(),
            });
        }
        if self.looks_like_qualified_wildcard() {
            let start = self.current().span.start;
            let first = self.expect_ident()?;
            let mut parts = vec![first];
            while self.at_punctuation(Punctuation::Dot)
                && !matches!(
                    self.tokens.get(self.cursor + 1).map(|token| &token.kind),
                    Some(TokenKind::Operator(Operator::Star))
                )
            {
                self.bump();
                parts.push(self.expect_ident()?);
            }
            let mut qualifier = QualifiedName {
                parts,
                span: Span::new(start, self.previous_end()),
            };
            self.expect_punctuation(Punctuation::Dot)?;
            self.expect_operator(Operator::Star)?;
            qualifier.span = Span::new(qualifier.span.start, self.previous_end());
            return Ok(SelectItem::Wildcard {
                qualifier: Some(qualifier),
                span: Span::new(start, self.previous_end()),
            });
        }
        let expression = self.parse_expr(0)?;
        let alias = if self.consume_keyword(Keyword::As).is_some() {
            Some(self.expect_ident()?)
        } else if self.current_is_unquoted_or_quoted_identifier() {
            Some(self.expect_ident()?)
        } else {
            None
        };
        Ok(SelectItem::Expr { expression, alias })
    }

    fn parse_table_ref(&mut self) -> Result<TableRef, ParseError> {
        let mut left = self.parse_table_atom()?;
        loop {
            let (kind, natural) = if self.consume_keyword(Keyword::Natural).is_some() {
                let kind = if self.consume_keyword(Keyword::Left).is_some() {
                    JoinKind::Left
                } else if self.consume_keyword(Keyword::Right).is_some() {
                    JoinKind::Right
                } else if self.consume_keyword(Keyword::Full).is_some() {
                    JoinKind::Full
                } else {
                    JoinKind::Natural
                };
                (kind, true)
            } else if self.consume_keyword(Keyword::Left).is_some() {
                self.consume_keyword(Keyword::Outer);
                (JoinKind::Left, false)
            } else if self.consume_keyword(Keyword::Right).is_some() {
                self.consume_keyword(Keyword::Outer);
                (JoinKind::Right, false)
            } else if self.consume_keyword(Keyword::Full).is_some() {
                self.consume_keyword(Keyword::Outer);
                (JoinKind::Full, false)
            } else if self.consume_keyword(Keyword::Cross).is_some() {
                (JoinKind::Cross, false)
            } else if self.consume_keyword(Keyword::Inner).is_some() {
                (JoinKind::Inner, false)
            } else if self.at_keyword(Keyword::Join) {
                (JoinKind::Inner, false)
            } else {
                break;
            };
            self.consume_keyword(Keyword::Join);
            let right = self.parse_table_atom()?;
            let constraint = if natural || kind == JoinKind::Cross {
                JoinConstraint::None
            } else if self.consume_keyword(Keyword::On).is_some() {
                JoinConstraint::On(self.parse_expr(0)?)
            } else if self.consume_keyword(Keyword::Using).is_some() {
                JoinConstraint::Using(self.parse_parenthesized_ident_list()?)
            } else {
                return Err(self.error_here("JOIN requires ON or USING"));
            };
            let span = Span::new(left_span(&left).start, right_span(&right).end);
            left = TableRef::Join {
                left: Box::new(left),
                kind,
                right: Box::new(right),
                constraint,
                span,
            };
        }
        Ok(left)
    }

    fn parse_table_atom(&mut self) -> Result<TableRef, ParseError> {
        let start = self.current().span.start;
        if self.consume_keyword(Keyword::Lateral).is_some() {
            self.expect_punctuation(Punctuation::LeftParen)?;
            let query = Box::new(self.parse_query()?);
            self.expect_punctuation(Punctuation::RightParen)?;
            let alias = self.expect_ident()?;
            return Ok(TableRef::Subquery {
                query,
                alias,
                lateral: true,
                span: Span::new(start, self.previous_end()),
            });
        }
        if self.consume_punctuation(Punctuation::LeftParen).is_some() {
            let query = Box::new(self.parse_query()?);
            self.expect_punctuation(Punctuation::RightParen)?;
            let alias = self.expect_ident()?;
            return Ok(TableRef::Subquery {
                query,
                alias,
                lateral: false,
                span: Span::new(start, self.previous_end()),
            });
        }
        if self.consume_keyword(Keyword::Values).is_some() {
            let rows = self.parse_values_rows()?;
            let alias = self.parse_optional_alias()?;
            return Ok(TableRef::Values {
                rows,
                alias,
                span: Span::new(start, self.previous_end()),
            });
        }
        let name = self.parse_qualified_name()?;
        let alias = self.parse_optional_alias()?;
        Ok(TableRef::Table {
            name,
            alias,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_insert(&mut self) -> Result<InsertStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Insert)?;
        self.expect_keyword(Keyword::Into)?;
        let table = self.parse_qualified_name()?;
        let columns = if self.consume_punctuation(Punctuation::LeftParen).is_some() {
            let values = self.parse_ident_list()?;
            self.expect_punctuation(Punctuation::RightParen)?;
            values
        } else {
            Vec::new()
        };
        let source = if self.consume_keyword(Keyword::Default).is_some() {
            self.expect_keyword(Keyword::Values)?;
            InsertSource::DefaultValues
        } else if self.consume_keyword(Keyword::Values).is_some() {
            InsertSource::Values(self.parse_values_rows()?)
        } else if self.at_keyword(Keyword::Select) || self.at_keyword(Keyword::With) {
            InsertSource::Query(Box::new(self.parse_query()?))
        } else {
            return Err(
                self.error_here("INSERT requires VALUES, DEFAULT VALUES, or a SELECT query")
            );
        };
        let returning = self.parse_returning()?;
        Ok(InsertStatement {
            table,
            columns,
            source,
            returning,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_update(&mut self) -> Result<UpdateStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Update)?;
        let table = self.parse_qualified_name()?;
        let alias = self.parse_optional_alias()?;
        self.expect_keyword(Keyword::Set)?;
        let mut assignments = Vec::new();
        loop {
            let assignment_start = self.current().span.start;
            let column = self.parse_qualified_name()?;
            if self.consume_operator(Operator::Equal).is_none()
                && self.consume_operator(Operator::Assignment).is_none()
            {
                return Err(self.error_here("expected '=' in UPDATE assignment"));
            }
            let value = self.parse_expr(0)?;
            assignments.push(Assignment {
                column,
                value,
                span: Span::new(assignment_start, self.previous_end()),
            });
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        let from = if self.consume_keyword(Keyword::From).is_some() {
            let mut tables = Vec::new();
            loop {
                tables.push(self.parse_table_ref()?);
                if self.consume_punctuation(Punctuation::Comma).is_none() {
                    break;
                }
            }
            tables
        } else {
            Vec::new()
        };
        let where_clause = if self.consume_keyword(Keyword::Where).is_some() {
            Some(self.parse_expr(0)?)
        } else {
            None
        };
        let returning = self.parse_returning()?;
        Ok(UpdateStatement {
            table,
            alias,
            assignments,
            from,
            where_clause,
            returning,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_delete(&mut self) -> Result<DeleteStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Delete)?;
        self.expect_keyword(Keyword::From)?;
        let table = self.parse_qualified_name()?;
        let alias = self.parse_optional_alias()?;
        let using = if self.consume_keyword(Keyword::Using).is_some() {
            let mut tables = Vec::new();
            loop {
                tables.push(self.parse_table_ref()?);
                if self.consume_punctuation(Punctuation::Comma).is_none() {
                    break;
                }
            }
            tables
        } else {
            Vec::new()
        };
        let where_clause = if self.consume_keyword(Keyword::Where).is_some() {
            Some(self.parse_expr(0)?)
        } else {
            None
        };
        let returning = self.parse_returning()?;
        Ok(DeleteStatement {
            table,
            alias,
            using,
            where_clause,
            returning,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_merge(&mut self) -> Result<MergeStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Merge)?;
        self.expect_keyword(Keyword::Into)?;
        let target = self.parse_qualified_name()?;
        let target_alias = self.parse_optional_alias()?;
        self.expect_keyword(Keyword::Using)?;
        let source = self.parse_table_atom()?;
        self.expect_keyword(Keyword::On)?;
        let on = self.parse_expr(0)?;
        let mut clauses = Vec::new();
        while self.consume_keyword(Keyword::When).is_some() {
            let matched = self.consume_keyword(Keyword::Matched).is_some();
            let not_matched = if matched {
                false
            } else {
                self.expect_keyword(Keyword::Not)?;
                self.expect_keyword(Keyword::Matched)?;
                true
            };
            let condition = if self.consume_keyword(Keyword::And).is_some() {
                Some(self.parse_expr(0)?)
            } else {
                None
            };
            self.expect_keyword(Keyword::Then)?;
            if matched {
                if self.consume_keyword(Keyword::Update).is_some() {
                    self.expect_keyword(Keyword::Set)?;
                    clauses.push(MergeClause::MatchedUpdate {
                        condition,
                        assignments: self.parse_assignments()?,
                    });
                } else if self.consume_keyword(Keyword::Delete).is_some() {
                    clauses.push(MergeClause::MatchedDelete { condition });
                } else {
                    return Err(self.error_here("MERGE MATCHED requires UPDATE or DELETE"));
                }
            } else if not_matched {
                self.expect_keyword(Keyword::Insert)?;
                let columns = if self.consume_punctuation(Punctuation::LeftParen).is_some() {
                    let values = self.parse_ident_list()?;
                    self.expect_punctuation(Punctuation::RightParen)?;
                    values
                } else {
                    Vec::new()
                };
                self.expect_keyword(Keyword::Values)?;
                self.expect_punctuation(Punctuation::LeftParen)?;
                let values = self.parse_expr_list(Punctuation::RightParen)?;
                self.expect_punctuation(Punctuation::RightParen)?;
                clauses.push(MergeClause::NotMatchedInsert {
                    condition,
                    columns,
                    values,
                });
            }
        }
        if clauses.is_empty() {
            return Err(self.error_here("MERGE requires at least one WHEN clause"));
        }
        Ok(MergeStatement {
            target,
            target_alias,
            source,
            on,
            clauses,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_begin(&mut self) -> Result<BeginStatement, ParseError> {
        let start = self.current().span.start;
        if self.consume_keyword(Keyword::Start).is_some() {
            self.consume_keyword(Keyword::Transaction);
        } else {
            self.expect_keyword(Keyword::Begin)?;
            self.consume_keyword(Keyword::Transaction);
        }
        let isolation = if self.consume_keyword(Keyword::Isolation).is_some() {
            self.expect_keyword(Keyword::Level)?;
            Some(if self.consume_keyword(Keyword::Read).is_some() {
                if self.consume_keyword(Keyword::Uncommitted).is_some() {
                    TransactionIsolation::ReadUncommitted
                } else {
                    self.expect_keyword(Keyword::Committed)?;
                    TransactionIsolation::ReadCommitted
                }
            } else if self.consume_keyword(Keyword::Repeatable).is_some() {
                self.expect_keyword(Keyword::Read)?;
                TransactionIsolation::RepeatableRead
            } else {
                self.expect_keyword(Keyword::Serializable)?;
                TransactionIsolation::Serializable
            })
        } else {
            None
        };
        let read_only = if self.consume_keyword(Keyword::Read).is_some() {
            if self.consume_keyword(Keyword::Only).is_some() {
                Some(true)
            } else {
                self.expect_keyword(Keyword::Write)?;
                Some(false)
            }
        } else if self.consume_keyword(Keyword::Write).is_some() {
            Some(false)
        } else {
            None
        };
        Ok(BeginStatement {
            isolation,
            read_only,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_commit(&mut self) -> Result<CommitStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Commit)?;
        self.consume_keyword(Keyword::Transaction);
        let chain = if self.consume_keyword(Keyword::And).is_some() {
            self.expect_keyword(Keyword::Chain)?;
            true
        } else {
            false
        };
        Ok(CommitStatement {
            chain,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_rollback(&mut self) -> Result<RollbackStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Rollback)?;
        self.consume_keyword(Keyword::Transaction);
        let to_savepoint = if self.consume_keyword(Keyword::To).is_some() {
            self.consume_keyword(Keyword::Savepoint);
            Some(self.expect_ident()?)
        } else {
            None
        };
        let chain = if self.consume_keyword(Keyword::And).is_some() {
            self.expect_keyword(Keyword::Chain)?;
            true
        } else {
            false
        };
        Ok(RollbackStatement {
            to_savepoint,
            chain,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_savepoint(&mut self) -> Result<SavepointStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Savepoint)?;
        let name = self.expect_ident()?;
        Ok(SavepointStatement {
            name,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_release(&mut self) -> Result<ReleaseStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Release)?;
        self.consume_keyword(Keyword::Savepoint);
        let name = self.expect_ident()?;
        Ok(ReleaseStatement {
            name,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_grant_kind(&mut self) -> Result<StatementKind, ParseError> {
        if self.next_token_is_privilege() {
            return Ok(StatementKind::Grant(self.parse_grant()?));
        }
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Grant)?;
        let roles = self.parse_ident_list()?;
        self.expect_keyword(Keyword::To)?;
        let grantees = self.parse_ident_list()?;
        Ok(StatementKind::GrantRole(GrantRoleStatement {
            roles,
            grantees,
            span: Span::new(start, self.previous_end()),
        }))
    }

    fn parse_revoke_kind(&mut self) -> Result<StatementKind, ParseError> {
        if self.next_token_is_privilege() {
            return Ok(StatementKind::Revoke(self.parse_revoke()?));
        }
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Revoke)?;
        let roles = self.parse_ident_list()?;
        self.expect_keyword(Keyword::From)?;
        let grantees = self.parse_ident_list()?;
        Ok(StatementKind::RevokeRole(RevokeRoleStatement {
            roles,
            grantees,
            span: Span::new(start, self.previous_end()),
        }))
    }

    fn next_token_is_privilege(&self) -> bool {
        matches!(
            self.tokens.get(self.cursor + 1).map(|token| &token.kind),
            Some(TokenKind::Keyword(
                Keyword::Connect
                    | Keyword::Usage
                    | Keyword::Create
                    | Keyword::Select
                    | Keyword::Insert
                    | Keyword::Update
                    | Keyword::Delete
                    | Keyword::References
                    | Keyword::Execute
                    | Keyword::All
            ))
        )
    }

    fn parse_grant(&mut self) -> Result<GrantStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Grant)?;
        let privileges = self.parse_privileges()?;
        self.expect_keyword(Keyword::On)?;
        let object = self.parse_grant_object()?;
        self.expect_keyword(Keyword::To)?;
        let grantees = self.parse_ident_list()?;
        let with_grant_option = if self.consume_keyword(Keyword::With).is_some() {
            self.expect_keyword(Keyword::Grant)?;
            self.expect_keyword(Keyword::Option)?;
            true
        } else {
            false
        };
        Ok(GrantStatement {
            privileges,
            object,
            grantees,
            with_grant_option,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_revoke(&mut self) -> Result<RevokeStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Revoke)?;
        let privileges = self.parse_privileges()?;
        self.expect_keyword(Keyword::On)?;
        let object = self.parse_grant_object()?;
        self.expect_keyword(Keyword::From)?;
        let grantees = self.parse_ident_list()?;
        let cascade = self.consume_keyword(Keyword::Cascade).is_some();
        Ok(RevokeStatement {
            privileges,
            object,
            grantees,
            cascade,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_privileges(&mut self) -> Result<Vec<Privilege>, ParseError> {
        let mut privileges = Vec::new();
        loop {
            let privilege = match self.current_keyword() {
                Some(Keyword::Connect) => {
                    self.bump();
                    Privilege::Connect
                }
                Some(Keyword::Usage) => {
                    self.bump();
                    Privilege::Usage
                }
                Some(Keyword::Create) => {
                    self.bump();
                    Privilege::Create
                }
                Some(Keyword::Select) => {
                    self.bump();
                    Privilege::Select
                }
                Some(Keyword::Insert) => {
                    self.bump();
                    Privilege::Insert
                }
                Some(Keyword::Update) => {
                    self.bump();
                    Privilege::Update
                }
                Some(Keyword::Delete) => {
                    self.bump();
                    Privilege::Delete
                }
                Some(Keyword::References) => {
                    self.bump();
                    Privilege::References
                }
                Some(Keyword::Execute) => {
                    self.bump();
                    Privilege::Execute
                }
                Some(Keyword::All) => {
                    self.bump();
                    self.consume_keyword(Keyword::Privileges);
                    Privilege::All
                }
                _ => return Err(self.error_here("expected privilege")),
            };
            privileges.push(privilege);
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        Ok(privileges)
    }

    fn parse_grant_object(&mut self) -> Result<GrantObject, ParseError> {
        match self.current_keyword() {
            Some(Keyword::Database) => {
                self.bump();
                Ok(GrantObject::Database(self.expect_ident()?))
            }
            Some(Keyword::Schema) => {
                self.bump();
                Ok(GrantObject::Schema(self.expect_ident()?))
            }
            Some(Keyword::Table) => {
                self.bump();
                Ok(GrantObject::Table(self.parse_qualified_name()?))
            }
            Some(Keyword::Sequence) => {
                self.bump();
                Ok(GrantObject::Sequence(self.parse_qualified_name()?))
            }
            Some(Keyword::Function) => {
                self.bump();
                Ok(GrantObject::Function(self.parse_qualified_name()?))
            }
            _ => Err(self.error_here("expected grant object type")),
        }
    }

    fn parse_analyze(&mut self) -> Result<AnalyzeStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Analyze)?;
        self.consume_keyword(Keyword::Table);
        let table = if self.at_clause_boundary() || self.at_eof() {
            None
        } else {
            Some(self.parse_qualified_name()?)
        };
        let columns = if self.consume_punctuation(Punctuation::LeftParen).is_some() {
            let values = self.parse_ident_list()?;
            self.expect_punctuation(Punctuation::RightParen)?;
            values
        } else {
            Vec::new()
        };
        Ok(AnalyzeStatement {
            table,
            columns,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_explain(&mut self) -> Result<ExplainStatement, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Explain)?;
        let analyze = self.consume_keyword(Keyword::Analyze).is_some();
        let verbose = self.consume_keyword(Keyword::Verbose).is_some();
        let statement = Box::new(self.parse_statement()?);
        Ok(ExplainStatement {
            analyze,
            verbose,
            statement,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_returning(&mut self) -> Result<Vec<SelectItem>, ParseError> {
        if self.consume_keyword(Keyword::Returning).is_none() {
            return Ok(Vec::new());
        }
        let mut items = Vec::new();
        loop {
            items.push(self.parse_select_item()?);
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        Ok(items)
    }

    fn parse_assignments(&mut self) -> Result<Vec<Assignment>, ParseError> {
        let mut assignments = Vec::new();
        loop {
            let start = self.current().span.start;
            let column = self.parse_qualified_name()?;
            if self.consume_operator(Operator::Equal).is_none()
                && self.consume_operator(Operator::Assignment).is_none()
            {
                return Err(self.error_here("expected '=' in assignment"));
            }
            let value = self.parse_expr(0)?;
            assignments.push(Assignment {
                column,
                value,
                span: Span::new(start, self.previous_end()),
            });
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        Ok(assignments)
    }

    fn parse_values_rows(&mut self) -> Result<Vec<Vec<Expr>>, ParseError> {
        let mut rows = Vec::new();
        loop {
            self.expect_punctuation(Punctuation::LeftParen)?;
            let values = self.parse_expr_list(Punctuation::RightParen)?;
            self.expect_punctuation(Punctuation::RightParen)?;
            rows.push(values);
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        Ok(rows)
    }

    fn parse_expr(&mut self, min_precedence: u8) -> Result<Expr, ParseError> {
        self.with_recursion(|parser| parser.parse_expr_inner(min_precedence))
    }

    fn parse_expr_inner(&mut self, min_precedence: u8) -> Result<Expr, ParseError> {
        let mut left = self.parse_prefix_expr()?;
        loop {
            if self.at_keyword(Keyword::Is) {
                let start = left.span.start;
                self.bump();
                let negated = self.consume_keyword(Keyword::Not).is_some();
                if self.consume_keyword(Keyword::Null).is_some() {
                    left = Expr {
                        kind: ExprKind::IsNull {
                            expression: Box::new(left),
                            negated,
                        },
                        span: Span::new(start, self.previous_end()),
                    };
                } else if self.consume_keyword(Keyword::True).is_some() {
                    left = Expr {
                        kind: ExprKind::IsTrue {
                            expression: Box::new(left),
                            negated,
                        },
                        span: Span::new(start, self.previous_end()),
                    };
                } else if self.consume_keyword(Keyword::False).is_some() {
                    left = Expr {
                        kind: ExprKind::IsTrue {
                            expression: Box::new(left),
                            negated: !negated,
                        },
                        span: Span::new(start, self.previous_end()),
                    };
                } else if self.consume_keyword(Keyword::Distinct).is_some() {
                    self.expect_keyword(Keyword::From)?;
                    let right = self.parse_expr(7)?;
                    let op = if negated {
                        BinaryOperator::IsNotDistinctFrom
                    } else {
                        BinaryOperator::IsDistinctFrom
                    };
                    left = Expr {
                        kind: ExprKind::Binary {
                            left: Box::new(left),
                            op,
                            right: Box::new(right.clone()),
                        },
                        span: Span::new(start, right.span.end),
                    };
                } else {
                    return Err(
                        self.error_here("expected NULL, TRUE, FALSE, or DISTINCT FROM after IS")
                    );
                }
                continue;
            }

            let negated = if min_precedence <= 3
                && self.at_keyword(Keyword::Not)
                && self
                    .peek_keyword(1)
                    .is_some_and(|k| matches!(k, Keyword::Between | Keyword::In | Keyword::Like))
            {
                self.bump();
                true
            } else {
                false
            };
            if self.consume_keyword(Keyword::Between).is_some() {
                if min_precedence > 3 {
                    break;
                }
                let low = self.parse_expr(4)?;
                self.expect_keyword(Keyword::And)?;
                let high = self.parse_expr(4)?;
                let span = Span::new(left.span.start, high.span.end);
                left = Expr {
                    kind: ExprKind::Between {
                        expression: Box::new(left),
                        negated,
                        low: Box::new(low),
                        high: Box::new(high),
                    },
                    span,
                };
                continue;
            }
            if self.consume_keyword(Keyword::In).is_some() {
                if min_precedence > 3 {
                    return Err(
                        self.error_here("IN expression has lower precedence than its context")
                    );
                }
                self.expect_punctuation(Punctuation::LeftParen)?;
                if self.at_keyword(Keyword::Select) || self.at_keyword(Keyword::With) {
                    let query = Box::new(self.parse_query()?);
                    self.expect_punctuation(Punctuation::RightParen)?;
                    let span = Span::new(left.span.start, self.previous_end());
                    left = Expr {
                        kind: ExprKind::InSubquery {
                            expression: Box::new(left),
                            negated,
                            query,
                        },
                        span,
                    };
                } else {
                    let list = self.parse_expr_list(Punctuation::RightParen)?;
                    self.expect_punctuation(Punctuation::RightParen)?;
                    let span = Span::new(left.span.start, self.previous_end());
                    left = Expr {
                        kind: ExprKind::InList {
                            expression: Box::new(left),
                            negated,
                            list,
                        },
                        span,
                    };
                }
                continue;
            }
            if self.consume_keyword(Keyword::Like).is_some() {
                let left_start = left.span.start;
                let right = self.parse_expr(4)?;
                let op = if negated {
                    BinaryOperator::NotLike
                } else {
                    BinaryOperator::Like
                };
                left = Expr {
                    kind: ExprKind::Binary {
                        left: Box::new(left),
                        op,
                        right: Box::new(right.clone()),
                    },
                    span: Span::new(left_start, right.span.end),
                };
                continue;
            }
            if negated {
                return Err(self.error_here("NOT must precede BETWEEN, IN, or LIKE"));
            }
            if self.consume_operator(Operator::Cast).is_some() {
                let data_type = self.parse_data_type()?;
                left = Expr {
                    kind: ExprKind::Cast {
                        expression: Box::new(left.clone()),
                        data_type,
                    },
                    span: Span::new(left.span.start, self.previous_end()),
                };
                continue;
            }
            let Some((op, precedence)) = self.current_binary_operator() else {
                break;
            };
            if precedence < min_precedence {
                break;
            }
            self.bump();
            let right = self.parse_expr(precedence + 1)?;
            let span = Span::new(left.span.start, right.span.end);
            left = Expr {
                kind: ExprKind::Binary {
                    left: Box::new(left),
                    op,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_prefix_expr(&mut self) -> Result<Expr, ParseError> {
        let token = self.current().clone();
        match token.kind {
            TokenKind::Number(value) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Literal(Literal::Number(value)),
                    span: token.span,
                })
            }
            TokenKind::StringLiteral(value) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Literal(Literal::String(value)),
                    span: token.span,
                })
            }
            TokenKind::Parameter(parameter) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Parameter(parameter),
                    span: token.span,
                })
            }
            TokenKind::Identifier(_) | TokenKind::QuotedIdentifier(_) => {
                self.parse_name_or_function_expr()
            }
            TokenKind::Operator(Operator::Plus) => {
                self.bump();
                let expression = self.parse_expr(8)?;
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOperator::Plus,
                        expression: Box::new(expression.clone()),
                    },
                    span: Span::new(token.span.start, expression.span.end),
                })
            }
            TokenKind::Operator(Operator::Minus) => {
                self.bump();
                let expression = self.parse_expr(8)?;
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOperator::Minus,
                        expression: Box::new(expression.clone()),
                    },
                    span: Span::new(token.span.start, expression.span.end),
                })
            }
            TokenKind::Operator(Operator::Star) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Star,
                    span: token.span,
                })
            }
            TokenKind::Punctuation(Punctuation::LeftParen) => {
                self.bump();
                if self.at_keyword(Keyword::Select) || self.at_keyword(Keyword::With) {
                    let query = Box::new(self.parse_query()?);
                    self.expect_punctuation(Punctuation::RightParen)?;
                    Ok(Expr {
                        kind: ExprKind::Subquery(query),
                        span: Span::new(token.span.start, self.previous_end()),
                    })
                } else {
                    let expression = self.parse_expr(0)?;
                    self.expect_punctuation(Punctuation::RightParen)?;
                    Ok(Expr {
                        kind: expression.kind,
                        span: Span::new(token.span.start, self.previous_end()),
                    })
                }
            }
            TokenKind::Keyword(Keyword::True) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Literal(Literal::Boolean(true)),
                    span: token.span,
                })
            }
            TokenKind::Keyword(Keyword::False) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Literal(Literal::Boolean(false)),
                    span: token.span,
                })
            }
            TokenKind::Keyword(Keyword::Null) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Literal(Literal::Null),
                    span: token.span,
                })
            }
            TokenKind::Keyword(Keyword::Not) => {
                self.bump();
                let expression = self.parse_expr(2)?;
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOperator::Not,
                        expression: Box::new(expression.clone()),
                    },
                    span: Span::new(token.span.start, expression.span.end),
                })
            }
            TokenKind::Keyword(Keyword::Exists) => {
                self.bump();
                self.expect_punctuation(Punctuation::LeftParen)?;
                let query = Box::new(self.parse_query()?);
                self.expect_punctuation(Punctuation::RightParen)?;
                Ok(Expr {
                    kind: ExprKind::Exists(query),
                    span: Span::new(token.span.start, self.previous_end()),
                })
            }
            TokenKind::Keyword(Keyword::Case) => self.parse_case_expr(),
            TokenKind::Keyword(Keyword::Cast) => self.parse_cast_expr(),
            TokenKind::Keyword(Keyword::Default) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Default,
                    span: token.span,
                })
            }
            TokenKind::Keyword(Keyword::CurrentDate) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::CurrentDate,
                    span: token.span,
                })
            }
            TokenKind::Keyword(Keyword::CurrentTime) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::CurrentTime,
                    span: token.span,
                })
            }
            TokenKind::Keyword(Keyword::CurrentTimestamp) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::CurrentTimestamp,
                    span: token.span,
                })
            }
            TokenKind::Keyword(
                Keyword::New
                | Keyword::Old
                | Keyword::RowNumber
                | Keyword::Rank
                | Keyword::DenseRank
                | Keyword::Lag
                | Keyword::Lead
                | Keyword::FirstValue
                | Keyword::LastValue,
            ) => self.parse_name_or_function_expr(),
            _ => Err(self.error_here("expected expression")),
        }
    }

    fn parse_name_or_function_expr(&mut self) -> Result<Expr, ParseError> {
        let name = self.parse_expression_name()?;
        if self.at_punctuation(Punctuation::LeftParen) {
            let start = name.span.start;
            self.bump();
            let distinct = self.consume_keyword(Keyword::Distinct).is_some();
            let args = if self.consume_operator(Operator::Star).is_some() {
                vec![Expr {
                    kind: ExprKind::Star,
                    span: self.previous_span(),
                }]
            } else if self.at_punctuation(Punctuation::RightParen) {
                Vec::new()
            } else {
                self.parse_expr_list(Punctuation::RightParen)?
            };
            self.expect_punctuation(Punctuation::RightParen)?;
            let filter = if self.consume_keyword(Keyword::Filter).is_some() {
                self.expect_punctuation(Punctuation::LeftParen)?;
                self.expect_keyword(Keyword::Where)?;
                let expression = self.parse_expr(0)?;
                self.expect_punctuation(Punctuation::RightParen)?;
                Some(Box::new(expression))
            } else {
                None
            };
            let over = if self.consume_keyword(Keyword::Over).is_some() {
                Some(self.parse_window_spec()?)
            } else {
                None
            };
            return Ok(Expr {
                kind: ExprKind::FunctionCall(FunctionCall {
                    name,
                    args,
                    distinct,
                    filter,
                    over,
                    span: Span::new(start, self.previous_end()),
                }),
                span: Span::new(start, self.previous_end()),
            });
        }
        if name.parts.len() == 1 {
            let Some(identifier) = name.parts.into_iter().next() else {
                return Err(self.error_here("empty expression name"));
            };
            Ok(Expr {
                kind: ExprKind::Identifier(identifier),
                span: name.span,
            })
        } else {
            Ok(Expr {
                kind: ExprKind::QualifiedName(name.clone()),
                span: name.span,
            })
        }
    }

    fn parse_case_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Case)?;
        let operand = if self.at_keyword(Keyword::When) {
            None
        } else {
            Some(Box::new(self.parse_expr(0)?))
        };
        let mut arms = Vec::new();
        while self.consume_keyword(Keyword::When).is_some() {
            let arm_start = self.previous_span().start;
            let when = self.parse_expr(0)?;
            self.expect_keyword(Keyword::Then)?;
            let then = self.parse_expr(0)?;
            arms.push(CaseArm {
                when,
                then,
                span: Span::new(arm_start, self.previous_end()),
            });
        }
        let else_result = if self.consume_keyword(Keyword::Else).is_some() {
            Some(Box::new(self.parse_expr(0)?))
        } else {
            None
        };
        self.expect_keyword(Keyword::End)?;
        Ok(Expr {
            kind: ExprKind::Case {
                operand,
                arms,
                else_result,
            },
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_cast_expr(&mut self) -> Result<Expr, ParseError> {
        let start = self.current().span.start;
        self.expect_keyword(Keyword::Cast)?;
        self.expect_punctuation(Punctuation::LeftParen)?;
        let expression = self.parse_expr(0)?;
        self.expect_keyword(Keyword::As)?;
        let data_type = self.parse_data_type()?;
        self.expect_punctuation(Punctuation::RightParen)?;
        Ok(Expr {
            kind: ExprKind::Cast {
                expression: Box::new(expression),
                data_type,
            },
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_window_spec(&mut self) -> Result<WindowSpec, ParseError> {
        let start = self.current().span.start;
        if self.consume_punctuation(Punctuation::LeftParen).is_none() {
            let name = self.expect_ident()?;
            return Ok(WindowSpec {
                name: Some(name),
                partition_by: Vec::new(),
                order_by: Vec::new(),
                frame: None,
                span: Span::new(start, self.previous_end()),
            });
        }
        let partition_by = if self.consume_keyword(Keyword::Partition).is_some() {
            self.expect_keyword(Keyword::By)?;
            self.parse_expr_list_until_window_clause()?
        } else {
            Vec::new()
        };
        let order_by = if self.consume_keyword(Keyword::Order).is_some() {
            self.expect_keyword(Keyword::By)?;
            self.parse_order_by_list()?
        } else {
            Vec::new()
        };
        let frame = if self.at_keyword(Keyword::Rows) || self.at_keyword(Keyword::Range) {
            Some(self.parse_window_frame()?)
        } else {
            None
        };
        self.expect_punctuation(Punctuation::RightParen)?;
        Ok(WindowSpec {
            name: None,
            partition_by,
            order_by,
            frame,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_window_frame(&mut self) -> Result<WindowFrame, ParseError> {
        let start = self.current().span.start;
        let unit = if self.consume_keyword(Keyword::Rows).is_some() {
            FrameUnit::Rows
        } else {
            self.expect_keyword(Keyword::Range)?;
            FrameUnit::Range
        };
        let (start_bound, end_bound) = if self.consume_keyword(Keyword::Between).is_some() {
            let first = self.parse_frame_bound()?;
            self.expect_keyword(Keyword::And)?;
            let end = self.parse_frame_bound()?;
            (first, Some(end))
        } else {
            (self.parse_frame_bound()?, None)
        };
        Ok(WindowFrame {
            unit,
            start: start_bound,
            end: end_bound,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_frame_bound(&mut self) -> Result<FrameBound, ParseError> {
        if self.consume_keyword(Keyword::Unbounded).is_some() {
            if self.consume_keyword(Keyword::Preceding).is_some() {
                Ok(FrameBound::Preceding(None))
            } else {
                self.expect_keyword(Keyword::Following)?;
                Ok(FrameBound::Following(None))
            }
        } else if self.consume_keyword(Keyword::Current).is_some() {
            self.expect_keyword(Keyword::Row)?;
            Ok(FrameBound::CurrentRow)
        } else {
            let expression = self.parse_expr(0)?;
            if self.consume_keyword(Keyword::Preceding).is_some() {
                Ok(FrameBound::Preceding(Some(Box::new(expression))))
            } else {
                self.expect_keyword(Keyword::Following)?;
                Ok(FrameBound::Following(Some(Box::new(expression))))
            }
        }
    }

    fn current_binary_operator(&self) -> Option<(BinaryOperator, u8)> {
        match &self.current().kind {
            TokenKind::Operator(operator) => Some(match operator {
                Operator::Plus => (BinaryOperator::Add, 6),
                Operator::Minus => (BinaryOperator::Subtract, 6),
                Operator::Star => (BinaryOperator::Multiply, 7),
                Operator::Slash => (BinaryOperator::Divide, 7),
                Operator::Percent => (BinaryOperator::Modulo, 7),
                Operator::Equal => (BinaryOperator::Equal, 4),
                Operator::NotEqual => (BinaryOperator::NotEqual, 4),
                Operator::Less => (BinaryOperator::Less, 4),
                Operator::LessEqual => (BinaryOperator::LessEqual, 4),
                Operator::Greater => (BinaryOperator::Greater, 4),
                Operator::GreaterEqual => (BinaryOperator::GreaterEqual, 4),
                Operator::Concat => (BinaryOperator::Concat, 5),
                Operator::BitAnd => (BinaryOperator::BitAnd, 5),
                Operator::BitOr => (BinaryOperator::BitOr, 5),
                Operator::BitXor => (BinaryOperator::BitXor, 5),
                Operator::Cast | Operator::Assignment => return None,
            }),
            TokenKind::Keyword(Keyword::And) => Some((BinaryOperator::And, 2)),
            TokenKind::Keyword(Keyword::Or) => Some((BinaryOperator::Or, 1)),
            _ => None,
        }
    }

    fn parse_expression_name(&mut self) -> Result<QualifiedName, ParseError> {
        let first = self.expect_expression_ident()?;
        let start = first.span.start;
        let mut parts = vec![first];
        while self.consume_punctuation(Punctuation::Dot).is_some() {
            parts.push(self.expect_expression_ident()?);
        }
        Ok(QualifiedName {
            parts,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_qualified_name(&mut self) -> Result<QualifiedName, ParseError> {
        let first = self.expect_ident()?;
        let start = first.span.start;
        let mut parts = vec![first];
        while self.consume_punctuation(Punctuation::Dot).is_some() {
            parts.push(self.expect_ident()?);
        }
        Ok(QualifiedName {
            parts,
            span: Span::new(start, self.previous_end()),
        })
    }

    fn parse_ident_list(&mut self) -> Result<Vec<Ident>, ParseError> {
        let mut values = vec![self.expect_ident()?];
        while self.consume_punctuation(Punctuation::Comma).is_some() {
            values.push(self.expect_ident()?);
        }
        Ok(values)
    }

    fn parse_parenthesized_ident_list(&mut self) -> Result<Vec<Ident>, ParseError> {
        self.expect_punctuation(Punctuation::LeftParen)?;
        let values = self.parse_ident_list()?;
        self.expect_punctuation(Punctuation::RightParen)?;
        Ok(values)
    }

    fn parse_parenthesized_expr(&mut self) -> Result<Expr, ParseError> {
        self.expect_punctuation(Punctuation::LeftParen)?;
        let expression = self.parse_expr(0)?;
        self.expect_punctuation(Punctuation::RightParen)?;
        Ok(expression)
    }

    fn parse_expr_list(&mut self, terminator: Punctuation) -> Result<Vec<Expr>, ParseError> {
        if self.at_punctuation(terminator) {
            return Ok(Vec::new());
        }
        let mut values = vec![self.parse_expr(0)?];
        while self.consume_punctuation(Punctuation::Comma).is_some() {
            values.push(self.parse_expr(0)?);
        }
        Ok(values)
    }

    fn parse_expr_list_until_clause(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut values = vec![self.parse_expr(0)?];
        while self.consume_punctuation(Punctuation::Comma).is_some() {
            values.push(self.parse_expr(0)?);
        }
        Ok(values)
    }

    fn parse_expr_list_until_window_clause(&mut self) -> Result<Vec<Expr>, ParseError> {
        self.parse_expr_list_until_clause()
    }

    fn parse_order_by_list(&mut self) -> Result<Vec<OrderByExpr>, ParseError> {
        let mut values = Vec::new();
        loop {
            let start = self.current().span.start;
            let expression = self.parse_expr(0)?;
            let direction = if self.consume_keyword(Keyword::Asc).is_some() {
                Some(OrderDirection::Asc)
            } else if self.consume_keyword(Keyword::Desc).is_some() {
                Some(OrderDirection::Desc)
            } else {
                None
            };
            let nulls = if self.consume_keyword(Keyword::Nulls).is_some() {
                if self.consume_keyword(Keyword::First).is_some() {
                    Some(NullsOrder::First)
                } else {
                    self.expect_keyword(Keyword::Last)?;
                    Some(NullsOrder::Last)
                }
            } else {
                None
            };
            values.push(OrderByExpr {
                expression,
                direction,
                nulls,
                span: Span::new(start, self.previous_end()),
            });
            if self.consume_punctuation(Punctuation::Comma).is_none() {
                break;
            }
        }
        Ok(values)
    }

    fn looks_like_qualified_wildcard(&self) -> bool {
        let Some(first) = self.tokens.get(self.cursor) else {
            return false;
        };
        if !matches!(
            first.kind,
            TokenKind::Identifier(_) | TokenKind::QuotedIdentifier(_)
        ) {
            return false;
        }
        let mut index = self.cursor + 1;
        while matches!(
            self.tokens.get(index).map(|token| &token.kind),
            Some(TokenKind::Punctuation(Punctuation::Dot))
        ) {
            if matches!(
                self.tokens.get(index + 1).map(|token| &token.kind),
                Some(TokenKind::Operator(Operator::Star))
            ) {
                return true;
            }
            if !matches!(
                self.tokens.get(index + 1).map(|token| &token.kind),
                Some(TokenKind::Identifier(_) | TokenKind::QuotedIdentifier(_))
            ) {
                return false;
            }
            index += 2;
        }
        false
    }

    fn starts_table_constraint(&self) -> bool {
        matches!(
            self.current_keyword(),
            Some(
                Keyword::Constraint
                    | Keyword::Primary
                    | Keyword::Unique
                    | Keyword::Foreign
                    | Keyword::Check
            )
        )
    }

    fn parse_if_not_exists(&mut self) -> bool {
        if self.consume_keyword(Keyword::If).is_some() {
            // The caller already consumed the object keyword; malformed
            // modifiers are reported by the following expect in the object
            // parser rather than being silently accepted.
            if self.consume_keyword(Keyword::Not).is_some()
                && self.consume_keyword(Keyword::Exists).is_some()
            {
                return true;
            }
        }
        false
    }

    fn parse_if_exists(&mut self) -> bool {
        if self.consume_keyword(Keyword::If).is_some()
            && self.consume_keyword(Keyword::Exists).is_some()
        {
            return true;
        }
        false
    }

    fn parse_optional_alias(&mut self) -> Result<Option<Ident>, ParseError> {
        if self.consume_keyword(Keyword::As).is_some() {
            return Ok(Some(self.expect_ident()?));
        }
        if self.current_is_unquoted_or_quoted_identifier() {
            return Ok(Some(self.expect_ident()?));
        }
        Ok(None)
    }

    fn expect_ident(&mut self) -> Result<Ident, ParseError> {
        let token = self.current().clone();
        match token.kind {
            TokenKind::Identifier(value) => {
                self.bump();
                Ok(Ident::new(value, false, token.span))
            }
            TokenKind::QuotedIdentifier(value) => {
                self.bump();
                Ok(Ident::new(value, true, token.span))
            }
            _ => Err(self.error_here("expected identifier")),
        }
    }

    fn expect_string_literal(&mut self) -> Result<String, ParseError> {
        let token = self.current().clone();
        let TokenKind::StringLiteral(value) = token.kind else {
            return Err(self.error_here("expected string literal"));
        };
        self.bump();
        Ok(value)
    }

    fn expect_expression_ident(&mut self) -> Result<Ident, ParseError> {
        let token = self.current().clone();
        match token.kind {
            TokenKind::Identifier(value) => {
                self.bump();
                Ok(Ident::new(value, false, token.span))
            }
            TokenKind::QuotedIdentifier(value) => {
                self.bump();
                Ok(Ident::new(value, true, token.span))
            }
            TokenKind::Keyword(keyword) => {
                let value = keyword_name(keyword);
                if matches!(
                    keyword,
                    Keyword::New
                        | Keyword::Old
                        | Keyword::RowNumber
                        | Keyword::Rank
                        | Keyword::DenseRank
                        | Keyword::Lag
                        | Keyword::Lead
                        | Keyword::FirstValue
                        | Keyword::LastValue
                        | Keyword::Current
                ) {
                    self.bump();
                    Ok(Ident::new(value, false, token.span))
                } else {
                    Err(self.error_here("expected identifier in expression"))
                }
            }
            _ => Err(self.error_here("expected identifier in expression")),
        }
    }

    fn expect_number(&mut self) -> Result<String, ParseError> {
        let token = self.current().clone();
        if let TokenKind::Number(value) = token.kind {
            self.bump();
            Ok(value)
        } else {
            Err(self.error_here("expected numeric literal"))
        }
    }

    fn expect_keyword(&mut self, keyword: Keyword) -> Result<Token, ParseError> {
        if self.at_keyword(keyword) {
            Ok(self.bump())
        } else {
            Err(self.error_here(&format!("expected keyword {}", keyword_name(keyword))))
        }
    }

    fn expect_punctuation(&mut self, punctuation: Punctuation) -> Result<Token, ParseError> {
        if self.at_punctuation(punctuation) {
            Ok(self.bump())
        } else {
            Err(self.error_here(&format!(
                "expected punctuation {}",
                punctuation_name(punctuation)
            )))
        }
    }

    fn expect_operator(&mut self, operator: Operator) -> Result<Token, ParseError> {
        if self.at_operator(operator) {
            Ok(self.bump())
        } else {
            Err(self.error_here("expected operator"))
        }
    }

    fn consume_keyword(&mut self, keyword: Keyword) -> Option<Token> {
        self.at_keyword(keyword).then(|| self.bump())
    }

    fn consume_punctuation(&mut self, punctuation: Punctuation) -> Option<Token> {
        self.at_punctuation(punctuation).then(|| self.bump())
    }

    fn consume_operator(&mut self, operator: Operator) -> Option<Token> {
        self.at_operator(operator).then(|| self.bump())
    }

    fn at_keyword(&self, keyword: Keyword) -> bool {
        self.current_keyword() == Some(keyword)
    }

    fn peek_keyword(&self, distance: usize) -> Option<Keyword> {
        self.tokens
            .get(self.cursor + distance)
            .and_then(|token| match token.kind {
                TokenKind::Keyword(keyword) => Some(keyword),
                _ => None,
            })
    }

    fn current_keyword(&self) -> Option<Keyword> {
        match self.current().kind {
            TokenKind::Keyword(keyword) => Some(keyword),
            _ => None,
        }
    }

    fn at_punctuation(&self, punctuation: Punctuation) -> bool {
        matches!(self.current().kind, TokenKind::Punctuation(value) if value == punctuation)
    }

    fn at_operator(&self, operator: Operator) -> bool {
        matches!(self.current().kind, TokenKind::Operator(value) if value == operator)
    }

    fn current_is_unquoted_or_quoted_identifier(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Identifier(_) | TokenKind::QuotedIdentifier(_)
        )
    }

    fn current_is_identifier_named(&self, value: &str) -> bool {
        matches!(&self.current().kind, TokenKind::Identifier(current) if current == value)
    }

    fn at_clause_boundary(&self) -> bool {
        matches!(
            self.current_keyword(),
            Some(
                Keyword::Where
                    | Keyword::Group
                    | Keyword::Having
                    | Keyword::Order
                    | Keyword::Limit
                    | Keyword::Offset
                    | Keyword::Returning
                    | Keyword::Into
                    | Keyword::From
                    | Keyword::To
            )
        ) || self.at_punctuation(Punctuation::Semicolon)
            || self.at_punctuation(Punctuation::RightParen)
    }

    fn current(&self) -> &Token {
        // Lexer always appends EOF, so this index is valid while parsing.
        &self.tokens[self.cursor.min(self.tokens.len().saturating_sub(1))]
    }

    fn bump(&mut self) -> Token {
        let token = self.current().clone();
        if !matches!(token.kind, TokenKind::Eof) {
            self.cursor = self.cursor.saturating_add(1);
        }
        token
    }

    fn at_eof(&self) -> bool {
        matches!(self.current().kind, TokenKind::Eof)
    }

    fn previous_end(&self) -> usize {
        if self.cursor == 0 {
            0
        } else {
            self.tokens[self.cursor - 1].span.end
        }
    }

    fn previous_span(&self) -> Span {
        if self.cursor == 0 {
            Span::empty(0)
        } else {
            self.tokens[self.cursor - 1].span
        }
    }

    fn span_from_previous(&self) -> Span {
        self.previous_span()
    }

    fn error_here(&self, message: &str) -> ParseError {
        ParseError(Diagnostic::new(
            SqlState::SyntaxError,
            self.current().span,
            message,
        ))
    }

    fn with_recursion<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        if self.recursion_depth >= MAX_PARSE_DEPTH {
            return Err(ParseError(Diagnostic::new(
                SqlState::StatementTooComplex,
                self.current().span,
                format!("statement nesting exceeds the limit of {MAX_PARSE_DEPTH}"),
            )));
        }
        self.recursion_depth += 1;
        let result = parse(self);
        self.recursion_depth -= 1;
        result
    }

    fn error_at(&self, span: Span, message: &str) -> ParseError {
        ParseError(Diagnostic::new(SqlState::SyntaxError, span, message))
    }

    fn feature_at(&self, span: Span, message: &str) -> ParseError {
        ParseError(Diagnostic::new(
            SqlState::FeatureNotSupported,
            span,
            message,
        ))
    }
}

fn keyword_name(keyword: Keyword) -> String {
    match keyword {
        Keyword::DenseRank => "DENSE_RANK".to_owned(),
        Keyword::FirstValue => "FIRST_VALUE".to_owned(),
        Keyword::LastValue => "LAST_VALUE".to_owned(),
        Keyword::RowNumber => "ROW_NUMBER".to_owned(),
        _ => format!("{keyword:?}").to_ascii_uppercase(),
    }
}

fn punctuation_name(punctuation: Punctuation) -> &'static str {
    match punctuation {
        Punctuation::Comma => "','",
        Punctuation::Dot => "'.'",
        Punctuation::Semicolon => "';'",
        Punctuation::LeftParen => "'('",
        Punctuation::RightParen => "')'",
        Punctuation::LeftBracket => "'['",
        Punctuation::RightBracket => "']'",
    }
}

fn left_span(table: &TableRef) -> Span {
    match table {
        TableRef::Table { span, .. }
        | TableRef::Subquery { span, .. }
        | TableRef::Values { span, .. }
        | TableRef::Join { span, .. } => *span,
    }
}

fn right_span(table: &TableRef) -> Span {
    left_span(table)
}

/// Parse all statements in a SQL string.
pub fn parse(source: &str) -> Result<Vec<Statement>, ParseError> {
    Parser::new(source)?.parse()
}

/// Alias for [`parse`] for callers that want to make the SQL boundary
/// explicit at the call site.
pub fn parse_sql(source: &str) -> Result<Vec<Statement>, ParseError> {
    parse(source)
}

/// Parse exactly one statement in a SQL string.
pub fn parse_one(source: &str) -> Result<Statement, ParseError> {
    Parser::new(source)?.parse_one()
}
