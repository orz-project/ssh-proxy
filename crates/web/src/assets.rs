use axum::{
    body::Body,
    extract::Path,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

pub(crate) const INDEX_HTML: &str = include_str!("../assets/index.html");

struct StaticAsset {
    path: &'static str,
    content_type: &'static str,
    contents: &'static str,
}

const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";

const ASSETS: &[StaticAsset] = &[
    StaticAsset {
        path: "styles/tokens.css",
        content_type: CSS,
        contents: include_str!("../assets/styles/tokens.css"),
    },
    StaticAsset {
        path: "styles/layout.css",
        content_type: CSS,
        contents: include_str!("../assets/styles/layout.css"),
    },
    StaticAsset {
        path: "styles/components.css",
        content_type: CSS,
        contents: include_str!("../assets/styles/components.css"),
    },
    StaticAsset {
        path: "styles/pages.css",
        content_type: CSS,
        contents: include_str!("../assets/styles/pages.css"),
    },
    StaticAsset {
        path: "styles/responsive.css",
        content_type: CSS,
        contents: include_str!("../assets/styles/responsive.css"),
    },
    StaticAsset {
        path: "scripts/app.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/app.js"),
    },
    StaticAsset {
        path: "scripts/api.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/api.js"),
    },
    StaticAsset {
        path: "scripts/state.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/state.js"),
    },
    StaticAsset {
        path: "scripts/dom.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/dom.js"),
    },
    StaticAsset {
        path: "scripts/dialogs.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/dialogs.js"),
    },
    StaticAsset {
        path: "scripts/theme.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/theme.js"),
    },
    StaticAsset {
        path: "scripts/presets.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/presets.js"),
    },
    StaticAsset {
        path: "scripts/views/connections.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/views/connections.js"),
    },
    StaticAsset {
        path: "scripts/views/connections/combobox.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/views/connections/combobox.js"),
    },
    StaticAsset {
        path: "scripts/views/connections/presets_panel.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/views/connections/presets_panel.js"),
    },
    StaticAsset {
        path: "scripts/views/tasks.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/views/tasks.js"),
    },
    StaticAsset {
        path: "scripts/views/tasks/results.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/views/tasks/results.js"),
    },
    StaticAsset {
        path: "scripts/views/tasks/live.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/views/tasks/live.js"),
    },
    StaticAsset {
        path: "scripts/views/logs.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/views/logs.js"),
    },
    StaticAsset {
        path: "scripts/views/settings.js",
        content_type: JS,
        contents: include_str!("../assets/scripts/views/settings.js"),
    },
];

pub(crate) async fn serve_asset(Path(path): Path<String>) -> Response {
    let Some(asset) = ASSETS.iter().find(|asset| asset.path == path) else {
        return (StatusCode::NOT_FOUND, "资源不存在").into_response();
    };
    let mut response = Response::new(Body::from(asset.contents));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}
