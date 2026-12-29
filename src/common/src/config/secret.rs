use std::collections::BTreeMap;

use anyhow::{ensure, Context, Result};

#[derive(Clone, Default)]
pub struct Secrets {
    environment: Option<BTreeMap<String, String>>,
}

impl Secrets {
    pub(super) fn overlay(&self, entries: &BTreeMap<String, String>) -> Self {
        let mut environment = self
            .environment
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        environment.extend(entries.clone());
        Self::from_environment(environment)
    }

    pub fn from_environment(environment: BTreeMap<String, String>) -> Self {
        Self {
            environment: Some(environment),
        }
    }

    pub fn resolve_optional(&self, reference: &str) -> Result<Option<String>> {
        if reference.is_empty() {
            return Ok(None);
        }
        self.resolve(reference).map(Some)
    }

    pub fn resolve(&self, reference: &str) -> Result<String> {
        ensure!(
            !reference.is_empty()
                && reference != "."
                && reference != ".."
                && reference
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
            "invalid secret reference"
        );
        if let Some(environment) = &self.environment {
            return environment
                .get(reference)
                .cloned()
                .with_context(|| format!("resolve environment secret {reference}"));
        }
        std::env::var(reference).with_context(|| format!("resolve environment secret {reference}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_bare_names_from_the_environment() {
        assert!(Secrets::default().resolve("PATH").unwrap() == std::env::var("PATH").unwrap());
        let secrets = Secrets::from_environment(BTreeMap::from([(
            "FIXTURE_KEY".into(),
            "fixture-value".into(),
        )]));
        assert_eq!(secrets.resolve_optional("").unwrap(), None);
        assert_eq!(secrets.resolve("FIXTURE_KEY").unwrap(), "fixture-value");
        for reference in ["", "..", "../FIXTURE_KEY", "${FIXTURE_KEY}", "missing"] {
            assert!(secrets.resolve(reference).is_err());
        }
    }
}
