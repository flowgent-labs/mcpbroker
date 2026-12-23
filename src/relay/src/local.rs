use std::path::PathBuf;

use anyhow::Result;
use mcp_broker_common::{config::CommandConfig, model::rpc::RpcError};
use serde_json::Value;

use crate::command::Runner;

pub struct LocalCommand(Runner);

impl LocalCommand {
    pub fn new(settings: CommandConfig, workspace: PathBuf, artifacts: PathBuf) -> Result<Self> {
        Ok(Self(Runner::new(
            settings,
            workspace,
            artifacts.clone(),
            artifacts,
        )?))
    }

    pub async fn execute(&self, args: Value) -> Result<Value, RpcError> {
        self.0
            .run(&args, &serde_json::json!(uuid::Uuid::new_v4()))
            .await
    }
}
