use anyhow::{bail, Result};
use jaq_core::{
    load::{Arena, File, Loader},
    Compiler, Ctx, RcIter,
};
use jaq_json::Val;
use serde_json::Value;

pub fn evaluate(expr: &str, input: Value, vars: Vec<(String, Value)>) -> Result<Value> {
    let loader = Loader::new(jaq_std::defs().chain(jaq_json::defs()));
    let arena = Arena::default();
    let modules = loader
        .load(
            &arena,
            File {
                code: expr,
                path: (),
            },
        )
        .map_err(|error| anyhow::anyhow!("jq parse error: {error:?}"))?;
    let variables: Vec<_> = vars.iter().map(|(name, _)| format!("${name}")).collect();
    let filter = Compiler::default()
        .with_funs(jaq_std::funs().chain(jaq_json::funs()))
        .with_global_vars(variables.iter().map(String::as_str))
        .compile(modules)
        .map_err(|error| anyhow::anyhow!("jq compile error: {error:?}"))?;
    let inputs = RcIter::new(core::iter::empty());
    let bindings = vars.into_iter().map(|(_, value)| Val::from(value));
    let mut outputs = Vec::new();
    for output in filter.run((Ctx::new(bindings, &inputs), Val::from(input))) {
        if outputs.len() >= 100_000 {
            bail!("jq produced too many results");
        }
        let output = output.map_err(|error| anyhow::anyhow!("jq execution error: {error}"))?;
        outputs.push(serde_json::from_str(&output.to_string())?);
    }
    Ok(match outputs.len() {
        0 => Value::Null,
        1 => outputs.pop().unwrap_or_default(),
        _ => Value::Array(outputs),
    })
}
