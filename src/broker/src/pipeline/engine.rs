use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use futures::{future::BoxFuture, stream, StreamExt, TryStreamExt};
use mcpbroker_common::{
    model::{ForEach, Query, Step, StepKind},
    utils::json::string,
};
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;
use tracing::Instrument as _;
use uuid::Uuid;

use crate::{
    native::NativeTools,
    upstream::{HttpClient, HttpRequest},
};

use super::{
    command::CommandClient,
    context::{navigate, parse_response, Caller, Scope},
    database::DatabaseClient,
};

pub(crate) struct Executor<'a> {
    native: &'a NativeTools,
    http: &'a HttpClient,
    command: &'a CommandClient,
    database: &'a DatabaseClient,
    jq_workers: &'a Arc<Semaphore>,
}

impl<'a> Executor<'a> {
    pub(crate) fn new(
        native: &'a NativeTools,
        http: &'a HttpClient,
        command: &'a CommandClient,
        database: &'a DatabaseClient,
        jq_workers: &'a Arc<Semaphore>,
    ) -> Self {
        Self {
            native,
            http,
            command,
            database,
            jq_workers,
        }
    }

    pub(crate) fn run<'call>(
        &'call self,
        steps: &'call [Step],
        input: &'call Value,
        caller: &'call Caller,
    ) -> BoxFuture<'call, Result<String>> {
        Box::pin(async move {
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
            let request_id = Uuid::new_v4().to_string();
            let scope = Scope {
                input,
                outputs: Default::default(),
                item: None,
                request_id: &request_id,
                mcp_request_id: &caller.request_id,
                timestamp: &stamp,
            };
            let value = execute(self, steps, scope, caller).await?;
            if let Value::String(value) = value {
                Ok(value)
            } else {
                Ok(serde_json::to_string_pretty(&value)?)
            }
        })
    }
}

fn execute<'a>(
    service: &'a Executor<'_>,
    steps: &'a [Step],
    mut scope: Scope<'a>,
    caller: &'a Caller,
) -> BoxFuture<'a, Result<Value>> {
    Box::pin(async move {
        for step in steps {
            let span = tracing::info_span!("pipeline.step",pipeline.step=%step.id,pipeline.kind=?step.kind,
                mcp.outcome=tracing::field::Empty,otel.status_code=tracing::field::Empty);
            let value = evaluate_step(service, step, &scope, caller)
                .instrument(span.clone())
                .await;
            mcpbroker_common::apm::trace::outcome(&span, value.is_ok());
            let value = value.with_context(|| format!("Step {:?}", step.id))?;
            if let Some(require) = &step.require {
                let empty = match &value {
                    Value::Null => true,
                    Value::Bool(flag) => !flag,
                    Value::String(text) => text.is_empty(),
                    Value::Array(list) => list.is_empty(),
                    Value::Object(map) => map.is_empty(),
                    _ => false,
                };
                if (require.non_empty && empty)
                    || (!require.field.is_empty()
                        && navigate(&value, &require.field).map_or(true, Value::is_null))
                {
                    let message = if require.message.is_empty() {
                        format!("Step {:?} validation failed", step.id)
                    } else {
                        require.message.clone()
                    };
                    bail!("{message}");
                }
            }
            if step.kind == StepKind::Return {
                return Ok(value);
            }
            scope.outputs.insert(step.id.clone(), value);
        }
        bail!("pipeline completed without a return")
    })
}

fn evaluate_step<'a>(
    service: &'a Executor<'_>,
    step: &'a Step,
    scope: &'a Scope<'_>,
    caller: &'a Caller,
) -> BoxFuture<'a, Result<Value>> {
    Box::pin(async move {
        if let Some(iteration) = &step.for_each {
            foreach(service, step, iteration, scope, caller).await
        } else {
            run_step(service, step, scope, caller).await
        }
    })
}

async fn project(
    service: &Executor<'_>,
    scope: &Scope<'_>,
    from: &str,
    expr: &str,
    vars: &BTreeMap<String, Value>,
) -> Result<Value> {
    let input = scope.from(from)?;
    if expr.is_empty() {
        return Ok(input);
    }
    let vars = vars
        .iter()
        .map(|(name, value)| {
            Ok((
                name.clone(),
                match value {
                    Value::String(text) => scope.reference(text)?,
                    _ => value.clone(),
                },
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let expression = expr.to_owned();
    let permit = service.jq_workers.clone().acquire_owned().await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        super::jq::evaluate(&expression, input, vars)
    })
    .await?
}

async fn run_step(
    service: &Executor<'_>,
    step: &Step,
    scope: &Scope<'_>,
    caller: &Caller,
) -> Result<Value> {
    let spec = &step.spec;
    match step.kind {
        StepKind::Jq | StepKind::Return => {
            project(service, scope, &spec.from, &spec.expr, &spec.vars).await
        }
        StepKind::Call if spec.is_mcp_call() => {
            let arguments = spec
                .vars
                .iter()
                .map(|(name, reference)| Ok((name.clone(), scope.resolve(reference)?)))
                .collect::<Result<Map<_, _>>>()?;
            service
                .http
                .call_mcp(
                    spec,
                    &caller.tool_name,
                    arguments,
                    caller.meta.as_ref(),
                    caller.session_id.as_ref(),
                )
                .await
        }
        StepKind::Call if spec.method.is_empty() => {
            let value = scope.resolve(&spec.args)?;
            let args = if value.is_null() {
                Map::new()
            } else {
                value
                    .as_object()
                    .context("call args must be an object")?
                    .clone()
            };
            let tool = service
                .native
                .find(&spec.tool, &spec.backend_ref)
                .with_context(|| format!("unknown native tool {}", spec.tool))?;
            let body = call_with_timeout(
                spec.timeout()?,
                service.native.execute_with_limit(
                    service.http,
                    tool,
                    args,
                    &caller.identity,
                    caller.session_id.as_ref(),
                    spec.max_response_bytes,
                ),
            )
            .await?;
            parse_response(body.as_bytes(), &spec.parse)
        }
        StepKind::Call => {
            let query = match &spec.query {
                Some(Query::Parameters(query)) => query
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), string(&scope.resolve(value)?))))
                    .collect::<Result<_>>()?,
                _ => Vec::new(),
            };
            let headers = spec
                .headers
                .iter()
                .map(|(key, value)| Ok((key.clone(), string(&scope.resolve(value)?))))
                .collect::<Result<_>>()?;
            let content_type = headers_get(&headers, "content-type");
            let http = HttpRequest {
                method: spec.method.clone(),
                max_response_bytes: spec.max_response_bytes,
                path: string(&scope.reference(&spec.path)?),
                query,
                headers,
                body: scope.resolve(&spec.body)?,
                content_type,
                pool: spec.pool.clone(),
                retry: spec.retry.clone(),
                session_id: caller.session_id.clone(),
                ..HttpRequest::default()
            };
            let reply = call_with_timeout(
                spec.timeout()?,
                service
                    .http
                    .call(&spec.backend_ref, &http, &caller.identity),
            )
            .await?;
            ensure!(
                (200..300).contains(&reply.status),
                "http {} {:?} returned {}",
                spec.method,
                spec.path,
                reply.status
            );
            Ok(json!({"body":parse_response(&reply.body, &spec.parse)?,"headers":reply.headers}))
        }
        StepKind::Sql => service.database.sql(spec, scope, service.jq_workers).await,
        StepKind::Mongo => service.database.mongo(spec, scope).await,
        StepKind::Command => service.command.call(spec, scope, &caller.tool_name).await,
    }
}

async fn call_with_timeout<T>(
    timeout: Option<Duration>,
    call: impl Future<Output = Result<T>>,
) -> Result<T> {
    match timeout {
        Some(timeout) => tokio::time::timeout(timeout, call)
            .await
            .context("call timed out")?,
        None => call.await,
    }
}

fn headers_get(headers: &BTreeMap<String, String>, key: &str) -> Option<String> {
    headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.clone())
}

async fn foreach(
    service: &Executor<'_>,
    step: &Step,
    iteration: &ForEach,
    scope: &Scope<'_>,
    caller: &Caller,
) -> Result<Value> {
    let items = match scope.reference(&iteration.items) {
        Ok(Value::Array(items)) => items,
        _ if iteration.on_missing == "skip" => return Ok(json!([])),
        Ok(_) => bail!("for_each in must resolve to an array"),
        Err(error) => return Err(error).context("failed to resolve for_each in"),
    };
    let name = if iteration.item_name.is_empty() {
        "item"
    } else {
        &iteration.item_name
    };
    let concurrency = scope
        .resolve(&iteration.concurrency)
        .ok()
        .and_then(|value| {
            value
                .as_f64()
                .map(|value| value as i64)
                .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
        })
        .unwrap_or(4)
        .clamp(1, 256) as usize;
    let tasks = stream::iter(items.into_iter().enumerate().map(|(index, item)| {
        let mut scope = scope.clone();
        scope.item = Some((name, item));
        async move {
            let result = async {
                for step in &iteration.before {
                    let output = evaluate_step(service, step, &scope, caller)
                        .await
                        .with_context(|| format!("step {:?}", step.id))?;
                    scope.outputs.insert(step.id.clone(), output);
                }
                let result = run_step(service, step, &scope, caller).await?;
                let Some(select) = &iteration.select else {
                    return Ok(result);
                };
                let name = if iteration.result.is_empty() {
                    &step.id
                } else {
                    &iteration.result
                };
                scope.outputs.insert(name.clone(), result);
                project(service, &scope, &select.from, &select.expr, &select.vars).await
            }
            .await;
            result.with_context(|| format!("for_each[{index}]"))
        }
    }));
    let items: Vec<Value> = if iteration.preserve_order {
        tasks.buffered(concurrency).try_collect().await?
    } else {
        tasks.buffer_unordered(concurrency).try_collect().await?
    };
    Ok(Value::Array(
        items.into_iter().filter(|item| !item.is_null()).collect(),
    ))
}
