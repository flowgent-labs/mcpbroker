use std::{env, fs, path::Path};

use chrono::DateTime;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let migration = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../../migration");
    let out = Path::new(&env::var("OUT_DIR")?).join("broker_migrations.rs");
    let mut generated = String::new();
    println!("cargo:rerun-if-changed={}", migration.display());

    for database in ["postgres", "sqlite"] {
        let mut scripts = Vec::new();
        for version in fs::read_dir(migration.join(database))? {
            let version = version?;
            let name = version
                .file_name()
                .into_string()
                .map_err(|_| "invalid migration directory encoding")?;
            let timestamp = DateTime::parse_from_str(&name, "%Y%m%dT%H%M%S%z")?;
            if !version.file_type()?.is_dir()
                || timestamp.format("%Y%m%dT%H%M%S%z").to_string() != name
            {
                return Err(format!(
                    "expected a yyyyMMddTHHmmss+zone directory: {}",
                    version.path().display()
                )
                .into());
            }
            let ddl = fs::read_to_string(version.path().join("init.ddl.sql"))?;
            let dml = fs::read_to_string(version.path().join("init.dml.sql"))?;
            scripts.push((timestamp, name, ddl, dml));
        }
        scripts.sort_by_key(|script| script.0);
        if scripts.is_empty() || scripts.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(format!("expected unambiguous migration versions for {database}").into());
        }
        generated.push_str(&format!(
            "const {}: &[Migration] = &[\n",
            database.to_uppercase()
        ));
        for (_, version, ddl, dml) in scripts {
            generated.push_str(&format!(
                "    Migration {{ version: {version:?}, ddl: {ddl:?}, dml: {dml:?} }},\n"
            ));
        }
        generated.push_str("];\n");
    }
    fs::write(out, generated)?;
    Ok(())
}
