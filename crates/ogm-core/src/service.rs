// SPDX-License-Identifier: MIT
//! Parts of the program itself that clients call like an extension: `extension.call` with the
//! service's name. The client protocol needs nothing new for them, and its rules hold: only
//! privileged callers, and `ogm-web` logs the calls.

use async_trait::async_trait;
use ogm_plugin_api::Value;
use ogm_protocol::api::ApiResult;

/// Not for plugins: the API that extensions and action providers get refuses services.
#[async_trait]
pub trait Service: Send + Sync {
    /// With a dot in it, which no plugin id has.
    fn name(&self) -> &str;

    async fn call(&self, method: &str, params: Value) -> ApiResult<Value>;
}
