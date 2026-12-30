//! Métricas para Prometheus. Los nombres y las etiquetas son los de siempre, para no romper tableros. Las del proceso
//! llevan los nombres que Prometheus espera de cualquier programa.

use crate::services::App;
use axum::extract::{MatchedPath, Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Una métrica y sus valores, uno por combinación de etiquetas.
pub struct Series {
    name: &'static str,
    help: &'static str,
    kind: &'static str,
    labels: &'static [&'static str],
    values: Mutex<BTreeMap<Vec<String>, f64>>,
}

impl Series {
    fn new(
        kind: &'static str,
        name: &'static str,
        help: &'static str,
        labels: &'static [&'static str],
    ) -> Self {
        let mut values = BTreeMap::new();
        // Sin etiquetas hay un solo valor, y se informa desde el principio.
        if labels.is_empty() {
            values.insert(Vec::new(), 0.0);
        }
        Self {
            name,
            help,
            kind,
            labels,
            values: Mutex::new(values),
        }
    }

    fn change(&self, labels: &[&str], change: impl FnOnce(&mut f64)) {
        debug_assert_eq!(labels.len(), self.labels.len(), "{}", self.name);
        let key = labels.iter().map(|l| l.to_string()).collect();
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        change(values.entry(key).or_default());
    }

    /// Las etiquetas van en el orden en que se declararon.
    pub fn add(&self, labels: &[&str], amount: f64) {
        self.change(labels, |value| *value += amount);
    }

    pub fn set(&self, labels: &[&str], amount: f64) {
        self.change(labels, |value| *value = amount);
    }

    fn write(&self, out: &mut String) {
        write_header(self.name, self.help, self.kind, out);
        let values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        for (labels, value) in values.iter() {
            let pairs = self.labels.iter().zip(labels);
            let pairs: String = pairs
                .map(|(name, value)| format!("{name}=\"{}\",", escape(value)))
                .collect();
            let _ = writeln!(out, "{}{{{pairs}app=\"kravn\"}} {value}", self.name);
        }
        out.push('\n');
    }
}

fn write_header(name: &str, help: &str, kind: &str, out: &mut String) {
    let _ = write!(out, "# HELP {name} {help}\n# TYPE {name} {kind}\n");
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}

pub struct Metrics {
    pub tool_calls: Series,
    pub tool_errors: Series,
    pub upstream_connected: Series,
    pub http_requests: Series,
    /// `kind`: input u output.
    pub llm_tokens: Series,
    /// `kind`: calls o tokens. `action`: warn o block.
    pub budget_blocks: Series,
    started: SystemTime,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            tool_calls: Series::new(
                "counter",
                "kravn_tool_calls_total",
                "Total MCP tool invocations proxied",
                &["server", "tool"],
            ),
            tool_errors: Series::new(
                "counter",
                "kravn_tool_call_errors_total",
                "Total failed MCP tool invocations",
                &["server", "tool"],
            ),
            upstream_connected: Series::new(
                "gauge",
                "kravn_upstream_connected",
                "Number of currently connected upstream MCP servers",
                &[],
            ),
            http_requests: Series::new(
                "counter",
                "kravn_http_requests_total",
                "HTTP requests handled",
                &["method", "route", "status"],
            ),
            llm_tokens: Series::new(
                "counter",
                "kravn_llm_tokens_total",
                "LLM tokens consumed via the gateway chat",
                &["kind", "model"],
            ),
            budget_blocks: Series::new(
                "counter",
                "kravn_budget_blocks_total",
                "Requests blocked (or warned) by a cost/quota budget",
                &["kind", "action"],
            ),
            started: SystemTime::now(),
        }
    }
}

impl Metrics {
    pub fn text(&self) -> String {
        let mut out = String::new();
        let started = self.started.duration_since(UNIX_EPOCH).unwrap_or_default();
        let process = process().into_iter().chain([(
            "process_start_time_seconds",
            "Start time of the process since unix epoch in seconds.",
            "gauge",
            started.as_secs() as f64,
        )]);
        for (name, help, kind, value) in process {
            write_header(name, help, kind, &mut out);
            let _ = writeln!(out, "{name}{{app=\"kravn\"}} {value}\n");
        }
        for series in [
            &self.tool_calls,
            &self.tool_errors,
            &self.upstream_connected,
            &self.http_requests,
            &self.llm_tokens,
            &self.budget_blocks,
        ] {
            series.write(&mut out);
        }
        out
    }
}

type Reading = (&'static str, &'static str, &'static str, f64);

/// Lo que dice el sistema de este proceso. Solo Linux lo publica en archivos; en otros no se informa.
fn process() -> Vec<Reading> {
    let file = |name: &str| std::fs::read_to_string(format!("/proc/self/{name}"));
    let mut out = Vec::new();
    if let Ok(stat) = file("stat") {
        out.extend(cpu_seconds(&stat).map(|value| {
            let help = "Total user and system CPU time spent in seconds.";
            ("process_cpu_seconds_total", help, "counter", value)
        }));
    }
    if let Ok(status) = file("status") {
        for (field, name, help) in [
            (
                "VmRSS:",
                "process_resident_memory_bytes",
                "Resident memory size in bytes.",
            ),
            (
                "VmSize:",
                "process_virtual_memory_bytes",
                "Virtual memory size in bytes.",
            ),
        ] {
            let value = kilobytes(&status, field);
            out.extend(value.map(|kb| (name, help, "gauge", kb * 1024.0)));
        }
    }
    if let Ok(open) = std::fs::read_dir("/proc/self/fd") {
        let help = "Number of open file descriptors.";
        out.push(("process_open_fds", help, "gauge", open.count() as f64));
    }
    if let Ok(limits) = file("limits") {
        let help = "Maximum number of open file descriptors.";
        let max = max_files(&limits);
        out.extend(max.map(|value| ("process_max_fds", help, "gauge", value)));
    }
    out
}

/// Campos 14 y 15 de `/proc/self/stat`, en centésimas de segundo. El segundo es el nombre del programa, entre
/// paréntesis, y puede traer espacios: se cuenta desde que se cierra.
fn cpu_seconds(stat: &str) -> Option<f64> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace().skip(11);
    let mut next = || fields.next()?.parse::<f64>().ok();
    Some((next()? + next()?) / 100.0)
}

fn kilobytes(status: &str, field: &str) -> Option<f64> {
    let line = status.lines().find_map(|line| line.strip_prefix(field))?;
    line.split_whitespace().next()?.parse().ok()
}

fn max_files(limits: &str) -> Option<f64> {
    let line = limits
        .lines()
        .find_map(|line| line.strip_prefix("Max open files"))?;
    line.split_whitespace().next()?.parse().ok()
}

/// Qué ruta atendió un pedido. La completa el enrutador, que está más adentro.
#[derive(Clone, Default)]
pub struct Handler(Arc<OnceLock<String>>);

impl Handler {
    pub fn route(&self) -> &str {
        self.0.get().map_or("unmatched", String::as_str)
    }
}

/// Cuenta cada pedido con su ruta declarada (`/api/users/{id}`), nunca con la dirección que llegó: cada
/// dirección distinta sería una serie nueva para siempre. Lo mismo vale para el método.
pub async fn count(State(app): State<App>, mut req: Request, next: Next) -> Response {
    let handler = Handler::default();
    req.extensions_mut().insert(handler.clone());
    let method = req.method().clone();
    let method = match method {
        Method::GET
        | Method::HEAD
        | Method::POST
        | Method::PUT
        | Method::PATCH
        | Method::DELETE
        | Method::OPTIONS => method.as_str(),
        _ => "other",
    };
    let res = next.run(req).await;
    let status = res.status();
    let labels = [method, handler.route(), status.as_str()];
    app.metrics.http_requests.add(&labels, 1.0);
    res
}

pub async fn remember_route(req: Request, next: Next) -> Response {
    let found = req.extensions();
    if let (Some(handler), Some(path)) = (found.get::<Handler>(), found.get::<MatchedPath>()) {
        let _ = handler.0.set(path.as_str().to_owned());
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_written_like_prometheus_expects() {
        let metrics = Metrics::default();
        metrics.tool_calls.add(&["s1", "a\"b\\c\nd"], 1.0);
        metrics.tool_calls.add(&["s1", "a\"b\\c\nd"], 2.0);
        metrics.llm_tokens.add(&["input", "m"], 1.5);
        let text = metrics.text();
        for line in [
            "# HELP kravn_tool_calls_total Total MCP tool invocations proxied",
            "# TYPE kravn_tool_calls_total counter",
            r#"kravn_tool_calls_total{server="s1",tool="a\"b\\c\nd",app="kravn"} 3"#,
            r#"kravn_llm_tokens_total{kind="input",model="m",app="kravn"} 1.5"#,
            "# TYPE kravn_upstream_connected gauge",
            r#"kravn_upstream_connected{app="kravn"} 0"#,
            "# TYPE process_start_time_seconds gauge",
        ] {
            assert!(text.lines().any(|l| l == line), "{line}\n{text}");
        }
        metrics.upstream_connected.set(&[], 7.0);
        metrics.upstream_connected.set(&[], 4.0);
        assert!(metrics
            .text()
            .contains("kravn_upstream_connected{app=\"kravn\"} 4\n"));
    }

    #[test]
    fn what_linux_says_about_the_process_is_understood() {
        let stat = "12 (kravn (x) y) S 1 12 12 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 9 0 100";
        assert_eq!(cpu_seconds(stat), Some(3.0));
        assert_eq!(cpu_seconds("roto"), None);
        let status = "Name:\tkravn\nVmSize:\t  200 kB\nVmRSS:\t   64 kB\n";
        assert_eq!(kilobytes(status, "VmRSS:"), Some(64.0));
        assert_eq!(kilobytes(status, "VmSwap:"), None);
        let limits = "Limit   Soft   Hard   Units\nMax open files            1024                 4096                 files\n";
        assert_eq!(max_files(limits), Some(1024.0));
        assert_eq!(max_files("Max open files   unlimited"), None);
    }
}
