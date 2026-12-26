use std::path::{Path, PathBuf};

use anyhow::Result;
use mcpbroker_common::{
    config::CommandConfig,
    model::{permissions::Permissions, rpc::RpcError},
};
use serde_json::Value;

use crate::command::{screen_remote, Runner};

pub fn authorize_remote(
    permissions: &Permissions,
    arguments: &Value,
    project: &Path,
) -> Result<(), RpcError> {
    screen_remote(permissions, arguments, project)
}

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
