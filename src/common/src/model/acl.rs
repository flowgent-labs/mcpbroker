use std::collections::BTreeSet;

use anyhow::{bail, ensure, Result};
use cel_interpreter::{Context, Program, Value};
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Acl {
    pub name: String,
    pub expr: String,
}

impl Acl {
    pub fn compile(&self) -> Result<Program> {
        Program::compile(&self.expr)
            .map_err(|error| anyhow::anyhow!("invalid ACL {}: {error}", self.name))
    }
}

pub(super) fn validate(acls: &[Acl]) -> Result<()> {
    let mut names = BTreeSet::new();
    for acl in acls {
        ensure!(!acl.name.trim().is_empty(), "ACL requires a name");
        ensure!(names.insert(&acl.name), "duplicate ACL {}", acl.name);
        acl.compile()?;
    }
    Ok(())
}

pub(super) fn require_allow(
    program: &Program,
    context: &Context<'_>,
    operation: &str,
) -> Result<()> {
    match program.execute(context) {
        Ok(Value::Bool(true)) => Ok(()),
        Ok(Value::Bool(false)) => bail!("{operation} ACL denied the query"),
        _ => bail!("{operation} ACL did not evaluate to a boolean decision"),
    }
}
