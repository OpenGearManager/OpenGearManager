// SPDX-License-Identifier: MIT
//! The session at `ogm-web`. It is in a cookie that scripts cannot read, so here it is only
//! asked whether there is one. `web/start.js` logs in.

use serde_json::Value;
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{RequestInit, Response};

const UNREACHABLE: &str = "Cannot reach the server.";

/// `Err`: there was no answer.
async fn request(method: &str, path: &str) -> Result<Response, String> {
    let failed = |_: JsValue| UNREACHABLE.to_owned();
    let init = RequestInit::new();
    init.set_method(method);
    let window = web_sys::window().ok_or(UNREACHABLE)?;
    let response = JsFuture::from(window.fetch_with_str_and_init(path, &init)).await;
    let response: Response = response.map_err(failed)?.dyn_into().map_err(failed)?;
    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    Err(format!("The server gave an unexpected answer ({status})."))
}

pub async fn is_logged_in() -> Result<bool, String> {
    let response = request("GET", "/api/session").await?;
    let text = response.text().map_err(|_| UNREACHABLE)?;
    let text = JsFuture::from(text).await.map_err(|_| UNREACHABLE)?;
    let answer: Value = serde_json::from_str(&text.as_string().unwrap_or_default())
        .map_err(|_| "The server gave an unexpected answer.")?;
    Ok(answer["state"] == "logged_in")
}

pub async fn log_out() -> Result<(), String> {
    request("POST", "/api/logout").await.map(|_| ())
}
