//! Print the canonical `snippets.schema.json` document to stdout.
//!
//! Used by `just schema` and `just docs-check` so the checked-in schema stays
//! byte-for-byte identical to the live `schemars` output.

fn main() {
    match snipstop_core::config::config_json_schema_string() {
        Ok(schema) => print!("{schema}"),
        Err(err) => {
            eprintln!("failed to render JSON schema: {err}");
            std::process::exit(2);
        }
    }
}
