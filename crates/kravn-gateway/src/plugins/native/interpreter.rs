//! El intérprete de Python. Espejo de `codeInterpreterPlugin`, en `plugins/native.ts`. Quien lo corre es
//! `crate::interpreter`.

use crate::interpreter::{cut, Interpreter};
use crate::plugins::sdk::{Args, Call, Config, Definition, File, Server, ToolResult};
use anyhow::Result;
use async_trait::async_trait;
use base64::prelude::{Engine, BASE64_STANDARD};
use serde_json::Value;
use std::sync::LazyLock;

static DEFINITION: LazyLock<Definition> =
    LazyLock::new(|| Definition::parse(include_str!("interpreter.json")));

pub struct Python(pub Interpreter);

#[async_trait]
impl Server for Python {
    fn definition(&self) -> &Definition {
        &DEFINITION
    }

    async fn call(&self, tool: &str, args: &Args, _: &Config, call: &Call) -> Result<ToolResult> {
        if tool != "kravn_run_python" {
            return Ok(ToolResult::error(format!("Unknown tool: {tool}")));
        }
        let code = args.get("code").and_then(Value::as_str).unwrap_or_default();
        if code.trim().is_empty() {
            return Ok(ToolResult::error("Error: no code provided."));
        }
        let mut files = Vec::new();
        for file in &call.files {
            let Ok(bytes) = BASE64_STANDARD.decode(&file.b64) else {
                let text = format!("Error: the file {} is not valid base64.", file.name);
                return Ok(ToolResult::error(text));
            };
            files.push((file.name.clone(), bytes));
        }

        let done = self.0.run(code.to_owned(), files).await;
        let mut parts = Vec::new();
        if done.timed_out {
            parts.push("Execution timed out.".to_owned());
        }
        for (name, log) in [("STDOUT", &done.stdout), ("STDERR", &done.stderr)] {
            if !log.trim().is_empty() {
                parts.push(format!("{name}:\n{}", cut(log, 4000)));
            }
        }
        if !done.outputs.is_empty() {
            let names: Vec<_> = done.outputs.iter().map(|o| o.name.as_str()).collect();
            parts.push(format!(
                "Files produced (offered to the user for download): {}",
                names.join(", ")
            ));
        }
        if parts.is_empty() {
            let text = match done.ok {
                true => "(no output)",
                false => "(execution failed with no output)",
            };
            parts.push(text.to_owned());
        }
        let files = done.outputs.iter();
        let files = files.map(|o| File::new(&o.name, &o.bytes, Some(mime(&o.name).to_owned())));
        Ok(ToolResult {
            is_error: Some(!done.ok),
            files: Some(files.collect()),
            ..ToolResult::text(parts.join("\n\n"))
        })
    }
}

fn mime(name: &str) -> &'static str {
    let name = name.to_lowercase();
    match name.rsplit('.').next().unwrap_or_default() {
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xls" => "application/vnd.ms-excel",
        "csv" => "text/csv",
        "json" => "application/json",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "html" => "text/html",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::tests::python;
    use crate::plugins::replay;

    #[tokio::test]
    async fn answers_like_the_ts() {
        let recorded = include_str!("../../../tests/fixtures/plugins/interpreter.json");
        replay::check(recorded, |_| Box::new(Python(python()))).await;
    }
}
