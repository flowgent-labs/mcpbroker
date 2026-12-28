use std::collections::BTreeSet;

use anyhow::{bail, ensure, Context, Result};
use cel_interpreter::{Context as CelContext, Program};
use polyglot_sql::{
    dialects::Dialect,
    expressions::{Expression, Identifier, Join, JoinKind},
    guard::ComplexityGuardOptions,
    parse_one_with_options,
    parser::{Parser, ParserConfig},
    query_analysis::{analyze_query, AnalyzeQueryOptions},
    tokens::TokenType,
    traversal::{is_aggregate, ExpressionWalk},
    ParseOptions,
};
use serde::Serialize;

use super::acl::require_allow;

pub use polyglot_sql::dialects::DialectType;

pub struct SqlRestrictions {
    pub allowed_tables: Vec<String>,
    pub denied_tables: Vec<String>,
    pub allowed_columns: Vec<String>,
    pub denied_columns: Vec<String>,
    pub allowed_functions: Vec<String>,
    pub denied_functions: Vec<String>,
    pub require_explicit_columns: bool,
}

#[derive(Serialize)]
struct SqlFacts {
    verb: &'static str,
    tables: BTreeSet<String>,
    projections: Vec<String>,
    functions: BTreeSet<String>,
    #[serde(skip)]
    columns: BTreeSet<String>,
    #[serde(skip)]
    implicit_columns: bool,
}

pub fn authorize(
    program: &Program,
    sql: &str,
    dialect: DialectType,
    database: &str,
    restrictions: &SqlRestrictions,
) -> Result<()> {
    // Parser errors may include the original statement.
    let facts =
        facts(sql, dialect, database).map_err(|_| anyhow::anyhow!("SQL analysis failed"))?;
    let SqlRestrictions {
        allowed_tables,
        denied_tables,
        allowed_columns,
        denied_columns,
        allowed_functions,
        denied_functions,
        require_explicit_columns,
    } = restrictions;
    ensure!(
        !require_explicit_columns || !facts.projections.iter().any(|name| name == "*"),
        "SQL ACL denied the query: explicit columns are required"
    );
    ensure!(
        (allowed_columns.is_empty() && denied_columns.is_empty()) || !facts.implicit_columns,
        "SQL ACL denied the query: column restrictions require identifiable columns"
    );
    enforce(
        "table",
        &facts.tables,
        allowed_tables,
        denied_tables,
        table_matches,
    )?;
    enforce(
        "column",
        &facts.columns,
        allowed_columns,
        denied_columns,
        |pattern, name, ignore_case| names_match(pattern, name, ignore_case),
    )?;
    enforce(
        "function",
        &facts.functions,
        allowed_functions,
        denied_functions,
        |pattern, name, _| {
            names_match(pattern, name, true)
                || name
                    .rsplit_once('.')
                    .is_some_and(|(_, name)| names_match(pattern, name, true))
        },
    )?;

    let mut context = CelContext::default();
    context.add_variable(
        "allowed_tables",
        expand_tables(allowed_tables, &facts.tables, false),
    )?;
    context.add_variable(
        "denied_tables",
        expand_tables(denied_tables, &facts.tables, true),
    )?;
    context.add_variable("allowed_columns", allowed_columns)?;
    context.add_variable("denied_columns", denied_columns)?;
    context.add_variable("allowed_functions", allowed_functions)?;
    context.add_variable("denied_functions", denied_functions)?;
    context.add_variable("require_explicit_columns", *require_explicit_columns)?;
    context.add_variable("sql", facts)?;
    require_allow(program, &context, "SQL")
}

fn enforce(
    kind: &str,
    names: &BTreeSet<String>,
    allowed: &[String],
    denied: &[String],
    matches: impl Fn(&str, &str, bool) -> bool,
) -> Result<()> {
    ensure!(
        names.iter().all(|name| {
            !denied.iter().any(|pattern| matches(pattern, name, true))
                && (allowed.is_empty()
                    || allowed.iter().any(|pattern| matches(pattern, name, false)))
        }),
        "SQL ACL denied the query: {kind} is outside the configured scope"
    );
    Ok(())
}

fn expand_tables(patterns: &[String], tables: &BTreeSet<String>, denied: bool) -> Vec<String> {
    let mut names: BTreeSet<_> = patterns.iter().cloned().collect();
    names.extend(
        tables
            .iter()
            .filter(|table| {
                patterns
                    .iter()
                    .any(|pattern| table_matches(pattern, table, denied))
            })
            .cloned(),
    );
    names.into_iter().collect()
}

fn table_matches(pattern: &str, table: &str, denied: bool) -> bool {
    names_match(pattern, table, denied)
        || pattern.strip_suffix(".*").is_some_and(|schema| {
            table
                .rsplit_once('.')
                .is_some_and(|(value, _)| names_match(schema, value, denied))
        })
        || denied
            && table.strip_suffix(".*").is_some_and(|schema| {
                pattern
                    .rsplit_once('.')
                    .is_some_and(|(value, _)| names_match(schema, value, true))
            })
}

fn names_match(pattern: &str, name: &str, ignore_case: bool) -> bool {
    pattern == name || ignore_case && pattern.eq_ignore_ascii_case(name)
}

pub fn select_body(sql: &str, dialect: DialectType) -> Result<&str> {
    let tokens = Dialect::get(dialect).tokenize(sql)?;
    let end = tokens
        .iter()
        .rev()
        .find(|token| !matches!(token.token_type, TokenType::Semicolon | TokenType::Eof))
        .context("SQL query is empty")?
        .span
        .end;
    let end = sql
        .char_indices()
        .nth(end)
        .map_or(sql.len(), |(offset, _)| offset);
    Ok(&sql[..end])
}

fn facts(sql: &str, dialect: DialectType, database: &str) -> Result<SqlFacts> {
    let guard = ComplexityGuardOptions {
        max_input_bytes: Some(64 * 1024),
        max_tokens: Some(4096),
        max_ast_nodes: Some(4096),
        max_parser_depth: Some(64),
        max_ast_depth: Some(64),
        ..Default::default()
    };
    let statement = parse_one_with_options(
        sql,
        dialect,
        &ParseOptions {
            complexity_guard: Some(guard),
        },
    )?;
    let statement = match statement {
        // Polyglot preserves ClickHouse SHOW and DESCRIBE as opaque commands in
        // dialect mode. Apply its structured parser to the original dialect tokens.
        Expression::Command(_) => parse_metadata(sql, dialect, guard)?,
        statement => statement,
    };
    let mut tables = BTreeSet::new();
    let mut query = None;
    let mut implicit_columns = false;
    let mut projection_source = &statement;
    let verb = match &statement {
        statement if is_query(statement) => {
            query = Some(sql.to_owned());
            "select"
        }
        Expression::Explain(explain) => {
            let inner = explain
                .statement()
                .filter(|inner| is_query(inner))
                .context("EXPLAIN requires a query")?;
            projection_source = inner;
            query = Some(Dialect::get(dialect).generate(inner)?);
            "explain"
        }
        Expression::Describe(describe) => {
            implicit_columns = true;
            tables.insert(metadata_table(&describe.target, database)?);
            "describe"
        }
        Expression::Show(show) => {
            match show.this.as_str() {
                "CREATE TABLE"
                | "CREATE VIEW"
                | "CREATE DICTIONARY"
                | "CREATE MATERIALIZED VIEW"
                | "CREATE LIVE VIEW" => {
                    implicit_columns = true;
                    tables.insert(metadata_table(
                        show.target.as_ref().context("missing SHOW target")?,
                        database,
                    )?);
                }
                "TABLES" => {
                    let database = match show.from.as_ref().or(show.scope.as_ref()) {
                        Some(Expression::Column(column)) if column.table.is_none() => {
                            &column.name.name
                        }
                        Some(Expression::Identifier(name)) => &name.name,
                        None => database,
                        _ => bail!("unresolved SHOW database"),
                    };
                    ensure!(identifier(database), "unsupported SHOW database");
                    tables.insert(format!("{database}.*"));
                }
                "DATABASES" => (),
                _ => bail!("unsupported SHOW statement"),
            }
            "show"
        }
        _ => bail!("unsupported SQL statement"),
    };

    ensure!(
        !matches!(dialect, DialectType::PostgreSQL | DialectType::BigQuery) || verb == "select",
        "PostgreSQL and BigQuery require a SELECT query"
    );
    let mut projections = Vec::new();
    let mut columns = BTreeSet::new();
    let mut row_names = BTreeSet::new();
    if let Some(query) = query {
        let analysis = analyze_query(
            &query,
            AnalyzeQueryOptions {
                dialect,
                complexity_guard: Some(guard),
                ..Default::default()
            },
        )?;
        let source_projections = select_projections(projection_source);
        for projection in &analysis.projections {
            let name = if projection.is_star {
                "*".into()
            } else if let Some(name) = &projection.name {
                name.clone()
            } else if let Some(source) = source_projections.get(projection.index) {
                Dialect::get(dialect).generate(source)?
            } else {
                bail!("unresolved SQL output projection");
            };
            projections.push(name);
            for reference in &projection.upstream {
                if reference.column != "*" {
                    columns.insert(reference.column.clone());
                }
            }
        }
        for occurrence in analysis.column_uses {
            for dependency in occurrence.references {
                let column = dependency.reference.column;
                if column != "*" {
                    columns.insert(column);
                }
            }
        }
        for relation in analysis.relations.iter().chain(&analysis.base_tables) {
            row_names.extend(relation.alias.iter().chain(&relation.table).cloned());
        }
        for table in analysis.base_tables {
            let name = table.table.as_deref().context("unresolved table")?;
            if dialect == DialectType::BigQuery {
                tables.insert(bigquery_table(
                    database,
                    table.catalog.as_deref(),
                    table.schema.as_deref(),
                    name,
                )?);
            } else {
                ensure!(
                    table.catalog.is_none(),
                    "cross-catalog SQL table references are unsupported"
                );
                ensure!(
                    dialect != DialectType::PostgreSQL || table.schema.is_some(),
                    "PostgreSQL table references require a schema"
                );
                tables.insert(table_name(
                    table.schema.as_deref().unwrap_or(database),
                    name,
                )?);
            }
        }
    }

    let mut functions = BTreeSet::new();
    let mut wildcard = false;
    for node in statement.find_all(|_| true) {
        let name = match node {
            Expression::Command(_)
            | Expression::Raw(_)
            | Expression::Insert(_)
            | Expression::Update(_)
            | Expression::Delete(_)
            | Expression::Merge(_) => bail!("unsupported SQL expression"),
            Expression::Function(function) => Some(function.name.to_ascii_lowercase()),
            Expression::AggregateFunction(function) => Some(function.name.to_ascii_lowercase()),
            Expression::Select(select) => {
                ensure!(
                    select.into.is_none()
                        && select.settings.is_none()
                        && select.format.is_none()
                        && select.locks.is_empty(),
                    "query may not override execution settings, destination, or format"
                );
                wildcard |= select.expressions.iter().any(is_wildcard_projection);
                collect_join_columns(&select.joins, dialect, &mut columns, &mut implicit_columns);
                None
            }
            Expression::JoinedTable(joined) => {
                collect_join_columns(&joined.joins, dialect, &mut columns, &mut implicit_columns);
                None
            }
            Expression::Column(column) if column.name.name != "*" => {
                let name = column_name(&column.name, dialect);
                implicit_columns |= column.table.is_none()
                    && row_names
                        .iter()
                        .any(|alias| alias.eq_ignore_ascii_case(&name));
                columns.insert(name);
                None
            }
            Expression::Dot(access) => {
                columns.insert(column_name(&access.field, dialect));
                None
            }
            Expression::MethodCall(call) => Some(call.method.name.to_ascii_lowercase()),
            node if is_aggregate(node) => Some(node.variant_name().to_owned()),
            node => {
                // Some built-ins are represented by dedicated AST nodes.
                Dialect::get(dialect)
                    .generate(node)
                    .ok()
                    .and_then(|rendered| {
                        let (name, _) = rendered.split_once('(')?;
                        identifier(name).then(|| name.to_ascii_lowercase())
                    })
            }
        };
        functions.extend(name);
    }
    if wildcard && !projections.iter().any(|name| name == "*") {
        projections.push("*".into());
    }
    implicit_columns |= projections.iter().any(|name| name == "*");
    Ok(SqlFacts {
        verb,
        tables,
        projections,
        functions,
        columns,
        implicit_columns,
    })
}

fn select_projections(query: &Expression) -> &[Expression] {
    match query {
        Expression::Select(select) => &select.expressions,
        Expression::Subquery(query) => select_projections(&query.this),
        Expression::Union(query) => select_projections(&query.left),
        Expression::Intersect(query) => select_projections(&query.left),
        Expression::Except(query) => select_projections(&query.left),
        _ => &[],
    }
}

fn is_wildcard_projection(expression: &Expression) -> bool {
    match expression {
        Expression::Star(_) | Expression::Columns(_) => true,
        Expression::Column(column) => column.name.name == "*",
        Expression::Dot(access) => access.field.name == "*",
        Expression::Alias(alias) => is_wildcard_projection(&alias.this),
        _ => false,
    }
}

fn column_name(name: &Identifier, dialect: DialectType) -> String {
    if dialect == DialectType::PostgreSQL && !name.quoted {
        name.name.to_ascii_lowercase()
    } else {
        name.name.clone()
    }
}

fn collect_join_columns(
    joins: &[Join],
    dialect: DialectType,
    columns: &mut BTreeSet<String>,
    implicit_columns: &mut bool,
) {
    for join in joins {
        columns.extend(join.using.iter().map(|name| column_name(name, dialect)));
        *implicit_columns |= matches!(
            join.kind,
            JoinKind::Natural
                | JoinKind::NaturalLeft
                | JoinKind::NaturalRight
                | JoinKind::NaturalFull
        );
    }
}

fn parse_metadata(
    sql: &str,
    dialect: DialectType,
    complexity_guard: ComplexityGuardOptions,
) -> Result<Expression> {
    let tokens = Dialect::get(dialect).tokenize(sql)?;
    ensure!(
        tokens.first().is_some_and(|token| matches!(
            token.token_type,
            TokenType::Show | TokenType::Describe | TokenType::Desc
        )),
        "unsupported SQL statement"
    );
    let mut parser = Parser::with_source(
        tokens,
        ParserConfig {
            complexity_guard,
            ..Default::default()
        },
        sql.to_owned(),
    );
    let mut statements = parser.parse()?;
    ensure!(statements.len() == 1, "expected one SQL statement");
    let statement = statements.pop().context("missing SQL statement")?;
    ensure!(
        matches!(statement, Expression::Show(_) | Expression::Describe(_)),
        "unresolved SQL metadata statement"
    );
    Ok(statement)
}

fn is_query(statement: &Expression) -> bool {
    match statement {
        Expression::Select(_)
        | Expression::Union(_)
        | Expression::Intersect(_)
        | Expression::Except(_) => true,
        Expression::Subquery(query) if query.alias.is_none() => is_query(&query.this),
        _ => false,
    }
}

fn metadata_table(target: &Expression, database: &str) -> Result<String> {
    match target {
        Expression::Table(table) if table.catalog.is_none() && table.identifier_func.is_none() => {
            table_name(
                table
                    .schema
                    .as_ref()
                    .map_or(database, |schema| &schema.name),
                &table.name.name,
            )
        }
        Expression::Identifier(name) => table_name(database, &name.name),
        _ => bail!("unresolved SQL metadata target"),
    }
}

fn bigquery_table(
    database: &str,
    catalog: Option<&str>,
    schema: Option<&str>,
    name: &str,
) -> Result<String> {
    let (project, dataset, name) = match (catalog, schema) {
        (catalog, Some(dataset)) => (catalog.unwrap_or(database), dataset, name),
        (None, None) => {
            // BigQuery also quotes an entire resource path with one pair of backticks.
            let parts: Vec<_> = name.split('.').collect();
            match parts.as_slice() {
                [project, dataset, name] => (*project, *dataset, *name),
                [dataset, name] => (database, *dataset, *name),
                _ => bail!("BigQuery table references require a dataset"),
            }
        }
        _ => bail!("BigQuery table references require a dataset"),
    };
    ensure!(
        !project.is_empty()
            && project
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)),
        "unsupported BigQuery project identifier"
    );
    Ok(format!("{}.{}", project, table_name(dataset, name)?))
}

fn table_name(database: &str, table: &str) -> Result<String> {
    ensure!(
        identifier(database) && identifier(table),
        "unsupported SQL table identifier"
    );
    Ok(format!("{database}.{table}"))
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}
