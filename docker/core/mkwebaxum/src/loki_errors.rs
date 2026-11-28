//! Loki capture for server errors.
//!
//! Two complementary hooks so that no 5xx escapes without a debug trail:
//!
//! 1. [`LokiErrorLayer`] — a tracing layer that forwards every `ERROR`-level
//!    event to Loki. Handlers already call `tracing::error!(%error, ...)` with
//!    the underlying cause (DB errors, external API failures, ...); this layer
//!    makes sure those messages actually reach Loki instead of being dropped.
//! 2. [`capture_server_errors`] — middleware that pushes a record to Loki for
//!    every 5xx response, covering endpoints that return a 500 without
//!    logging the cause.
//!
//! Both pushes are spawned on the Tokio runtime (fire-and-forget,
//! best-effort diagnostics): awaiting them inline would delay error responses
//! by the full Loki timeout/retry budget whenever Loki is unreachable.

use axum::{extract::Request, middleware::Next, response::Response};
use serde_json::json;
use std::collections::HashMap;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// Collects the formatted fields of a tracing event into a JSON map.
struct FieldRecorder {
    fields: HashMap<String, String>,
}

impl Visit for FieldRecorder {
    // `%field` (Display) and `?field`/`field` (Debug) both arrive here.
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.fields
            .insert(field.name().to_string(), format!("{value:?}"));
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.fields
            .insert(field.name().to_string(), value.to_string());
    }
}

/// Tracing layer: forward `ERROR`-level events to Loki.
pub struct LokiErrorLayer;

impl<S> Layer<S> for LokiErrorLayer
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        if *event.metadata().level() != tracing::Level::ERROR {
            return;
        }
        let mut recorder = FieldRecorder {
            fields: HashMap::new(),
        };
        event.record(&mut recorder);
        let payload = json!({
            "level": "error",
            "message": event.metadata().name(),
            "module": event.metadata().module_path(),
            "target": event.metadata().target(),
            "line": event.metadata().line().unwrap_or(0),
            "fields": recorder.fields,
        });
        tokio::spawn(async move {
            if let Err(error) =
                mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(payload).await
            {
                eprintln!("loki push error: {error}");
            }
        });
    }
}

/// Middleware: push every 5xx response to Loki with request context.
pub async fn capture_server_errors(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().to_string();
    let response = next.run(req).await;
    let status = response.status();
    if status.is_server_error() {
        let status_u16 = status.as_u16();
        tokio::spawn(async move {
            if let Err(error) = mk_lib_logging::mk_lib_logging_loki::mk_logging_loki_push(json!({
                "level": "error",
                "message": format!("HTTP {status_u16} response"),
                "module": module_path!(),
                "method": method.to_string(),
                "path": path,
                "status": status_u16,
            }))
            .await
            {
                eprintln!("loki push error: {error}");
            }
        });
    }
    response
}
