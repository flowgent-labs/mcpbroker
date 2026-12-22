use std::{sync::Arc, time::Duration};

use anyhow::Context as _;
use kube::{
    api::DynamicObject,
    runtime::{
        controller::Action,
        finalizer::{self, Event},
    },
    Api, ResourceExt,
};
use mcp_broker_common::model::{
    resource::{ApplyResource, KubernetesOwner},
    Manifest,
};

use super::{api::BrokerApi, status};

const FINALIZER: &str = "mcpbroker.io/workload";

pub(super) struct Context {
    pub(super) api: Api<DynamicObject>,
    pub(super) broker: BrokerApi,
    pub(super) interval: Duration,
}

#[derive(Debug, thiserror::Error)]
#[error("{0:#}")]
pub(super) struct ReconcileError(#[from] anyhow::Error);

type Error = finalizer::Error<ReconcileError>;

pub(super) async fn reconcile(
    resource: Arc<DynamicObject>,
    context: Arc<Context>,
) -> Result<Action, Error> {
    finalizer::finalizer(&context.api, FINALIZER, resource, |event| async {
        match event {
            Event::Apply(resource) => apply(&context, &resource)
                .await
                .map_err(ReconcileError::from),
            Event::Cleanup(resource) => cleanup(&context, &resource)
                .await
                .map_err(ReconcileError::from),
        }
    })
    .await
}

pub(super) fn retry(
    _resource: Arc<DynamicObject>,
    _error: &Error,
    _context: Arc<Context>,
) -> Action {
    Action::requeue(Duration::from_secs(10))
}

async fn apply(context: &Context, resource: &DynamicObject) -> anyhow::Result<Action> {
    let generation = resource.metadata.generation.unwrap_or(1);
    let outcome = async {
        let manifest = Manifest::from_resource(serde_json::to_value(resource)?)?;
        let owner = owner(resource)?;
        context
            .broker
            .apply(
                &resource.name_any(),
                ApplyResource {
                    owner,
                    generation,
                    manifest,
                },
            )
            .await
    }
    .await;

    match outcome {
        Ok(applied) => {
            status::update(
                &context.api,
                resource,
                generation,
                true,
                "Applied",
                "",
                applied.endpoint,
            )
            .await?;
            Ok(Action::requeue(context.interval))
        }
        Err(error) => {
            let message: String = error.to_string().chars().take(1024).collect();
            if let Err(status_error) = status::update(
                &context.api,
                resource,
                generation,
                false,
                "ReconciliationFailed",
                &message,
                None,
            )
            .await
            {
                tracing::warn!(resource = resource.name_any(), %status_error, "could not report CR status");
            }
            Err(error)
        }
    }
}

async fn cleanup(context: &Context, resource: &DynamicObject) -> anyhow::Result<Action> {
    context
        .broker
        .delete(&resource.name_any(), owner(resource)?)
        .await?;
    Ok(Action::await_change())
}

fn owner(resource: &DynamicObject) -> anyhow::Result<KubernetesOwner> {
    Ok(KubernetesOwner {
        namespace: resource
            .namespace()
            .context("VirtualMCPServer namespace is missing")?,
        uid: resource.uid().context("VirtualMCPServer UID is missing")?,
    })
}
