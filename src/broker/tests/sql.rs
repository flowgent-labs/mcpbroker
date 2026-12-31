use mcpbroker_common::model::{database::DatabaseDialect, Manifest};

#[test]
fn the_build_reports_disabled_database_features() {
    for (dialect, feature, enabled) in [
        (
            DatabaseDialect::Postgres,
            "db-postgres",
            cfg!(feature = "db-postgres"),
        ),
        (
            DatabaseDialect::Mongo,
            "db-mongodb",
            cfg!(feature = "db-mongodb"),
        ),
        (
            DatabaseDialect::ClickHouse,
            "db-clickhouse",
            cfg!(feature = "db-clickhouse"),
        ),
        (
            DatabaseDialect::BigQuery,
            "db-bigquery",
            cfg!(feature = "db-bigquery"),
        ),
    ] {
        match dialect.require_enabled() {
            Ok(()) => assert!(enabled),
            Err(error) => assert!(!enabled && error.to_string().contains(feature), "{error}"),
        }
    }
    if !cfg!(feature = "db-clickhouse") {
        let manifest = r#"
apiVersion: mcpbroker.io/v1
kind: VirtualMCPServer
metadata: {name: clickhouse-test}
spec:
  backends:
    services:
      - {name: warehouse, kind: database, database: {dialect: clickhouse, host: localhost}}
"#;
        let error = Manifest::parse(manifest).err().unwrap();
        assert!(format!("{error:#}").contains("requires Cargo feature db-clickhouse"));
    }
}

#[cfg(feature = "db-postgres")]
#[test]
fn sql_configuration_is_validated_before_deployment() {
    let manifest = r#"
apiVersion: mcpbroker.io/v1
kind: VirtualMCPServer
metadata: {name: sql-fixture}
spec:
  backends:
    auths:
      - name: database
        mode: password
        secretRef: FIXTURE_PASSWORD
        username: reader
    services:
      - name: database
        kind: database
        database:
          dialect: postgres
          database: warehouse
          host: localhost
          port: 5432
          maxConnections: 3
          connectTimeout: 2s
          idleTimeout: 30s
        authRef: database
  sqlAcls:
    - {name: readonly, expr: "sql.verb == 'select'"}
  virtualTools:
    - name: query
      pipeline:
        - id: rows
          kind: sql
          spec: {backendRef: database, sqlAclRef: readonly, query: 'SELECT 1'}
        - id: done
          kind: return
          spec: {from: '$rows'}
"#;
    Manifest::parse(manifest).unwrap();
    for (before, after, expected) in [
        (
            "          dialect: postgres
",
            "",
            "missing field `dialect`",
        ),
        ("sqlAclRef: readonly", "sqlAclRef: missing", "unknown ACL"),
        (
            "sqlAclRef: readonly",
            "sqlAclRef: readonly, sqlAclRef: readonly",
            "duplicate entry",
        ),
        (
            "sqlAclRef: readonly",
            "sql_acl_ref: readonly",
            "unknown field",
        ),
        ("sql.verb == 'select'", "sql.verb ???", "invalid ACL"),
        (
            "query: 'SELECT 1'",
            "query: ''",
            "sql requires a query string",
        ),
        (
            "maxConnections: 3",
            "maxConnections: 0",
            "max_connections must be positive",
        ),
        (
            "connectTimeout: 2s",
            "connectTimeout: 0s",
            "connect_timeout must be positive",
        ),
    ] {
        let error = Manifest::parse(&manifest.replace(before, after))
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }
}

#[cfg(feature = "db-postgres")]
#[test]
fn sql_analysis_and_cel_check_tables_columns_functions_and_projections() {
    use cel_interpreter::Program;
    use mcpbroker_common::model::sql::{authorize, DialectType, SqlRestrictions};

    let restrictions = SqlRestrictions {
        allowed_tables: vec!["public.*".into()],
        denied_tables: vec!["public.private".into()],
        allowed_columns: vec!["id".into(), "password".into(), "value".into()],
        denied_columns: vec!["password".into()],
        allowed_functions: vec!["count".into(), "sum".into()],
        denied_functions: vec!["sum".into()],
        require_explicit_columns: true,
    };
    let program = Program::compile(
        "sql.verb == 'select' && require_explicit_columns
         && sql.tables.all(t, t in allowed_tables)
         && sql.projections.all(p, p in ['id', 'event_id', 'n'])
         && ('public.policy_error' in sql.tables ? sql.missing : true)",
    )
    .unwrap();
    for query in [
        "WITH visible AS (SELECT id FROM public.events) SELECT count(*) AS n FROM visible",
        "SELECT id AS event_id FROM public.events",
    ] {
        authorize(
            &program,
            query,
            DialectType::PostgreSQL,
            "warehouse",
            &restrictions,
        )
        .unwrap_or_else(|error| panic!("{query}: {error}"));
    }
    for (query, expected) in [
        ("SELECT id FROM outside.events", "table is outside"),
        ("SELECT id FROM public.private", "table is outside"),
        (
            "SELECT password AS id FROM public.events",
            "column is outside",
        ),
        (
            "SELECT id FROM public.events WHERE password = 'test'",
            "column is outside",
        ),
        (
            "SELECT income AS id FROM public.events",
            "column is outside",
        ),
        (
            "SELECT sum(value) AS n FROM public.events",
            "function is outside",
        ),
        (
            "SELECT max(value) AS n FROM public.events",
            "function is outside",
        ),
        ("SELECT * FROM public.events", "explicit columns"),
        ("SELECT e.* FROM public.events e", "explicit columns"),
        (
            "WITH visible AS (SELECT * FROM public.events) SELECT id FROM visible",
            "explicit columns",
        ),
        (
            "SELECT id FROM public.events UNION ALL SELECT * FROM public.events",
            "explicit columns",
        ),
        ("SELECT id AS hidden FROM public.events", "SQL ACL denied"),
        ("SELECT id FROM public.policy_error", "did not evaluate"),
        ("SELECT (", "SQL analysis failed"),
        ("SELECT 1; SELECT 2", "SQL analysis failed"),
    ] {
        let error = authorize(
            &program,
            query,
            DialectType::PostgreSQL,
            "warehouse",
            &restrictions,
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{query}: {error}");
    }
    let unrestricted = SqlRestrictions {
        allowed_tables: vec![],
        denied_tables: vec![],
        allowed_columns: vec![],
        denied_columns: vec![],
        allowed_functions: vec![],
        denied_functions: vec![],
        require_explicit_columns: false,
    };
    let wildcard = Program::compile(
        "'*' in sql.projections && !require_explicit_columns
        && allowed_tables.size() == 0 && denied_tables.size() == 0
        && allowed_columns.size() == 0 && denied_columns.size() == 0
        && allowed_functions.size() == 0 && denied_functions.size() == 0",
    )
    .unwrap();
    authorize(
        &wildcard,
        "SELECT * FROM public.events",
        DialectType::PostgreSQL,
        "warehouse",
        &unrestricted,
    )
    .unwrap();
}
