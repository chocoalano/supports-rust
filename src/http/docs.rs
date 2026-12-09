//! Swagger UI di `/docs`, seluruh asetnya tertanam di program sehingga jalan tanpa internet.

use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use serde_json::{Map, Value};
use utoipa_swagger_ui::{Config, SwaggerUi};

const SPEC: &str = include_str!("openapi.json");
/// Pengganti initializer bawaan Swagger UI; menambah pemutar audio (lihat berkasnya).
const INITIALIZER: &str = include_str!("swagger-initializer.js");

/// Spesifikasi dengan versi program dan path sesuai `FSA_API_PREFIX`.
pub(super) fn spec(prefix: &str) -> Value {
    let mut spec: Value = serde_json::from_str(SPEC).expect("openapi.json tertanam sah");
    spec["info"]["version"] = env!("CARGO_PKG_VERSION").into();
    if let Some(paths) = spec["paths"].as_object_mut() {
        let prefixed: Map<String, Value> = std::mem::take(paths)
            .into_iter()
            .map(|(path, item)| (format!("{prefix}{path}"), item))
            .collect();
        *paths = prefixed;
    }
    spec
}

async fn initializer() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript"),
            // Skripnya ikut versi program; jangan biarkan browser memakai salinan lama.
            (header::CACHE_CONTROL, "no-cache"),
        ],
        INITIALIZER,
    )
}

pub fn router<S: Clone + Send + Sync + 'static>(prefix: &str) -> Router<S> {
    let ui: Router<S> = SwaggerUi::new("/docs")
        .external_url_unchecked("/openapi.json", spec(prefix))
        .config(Config::new(["/openapi.json"]).validator_url("none"))
        .into();
    // Rute tetap lebih diutamakan daripada rute `/docs/{*berkas}` milik Swagger UI.
    ui.route("/docs/swagger-initializer.js", get(initializer))
}
