// SPDX-License-Identifier: MIT
//! Cost of the plugin library boundary for an action provider: `types` of the built-in
//! actions, linked into the program and loaded as a library. See `boundary.rs`.
//!
//! Needs the `actions` feature (the provider linked in).

#[macro_use]
mod common;

use std::sync::Arc;

use ogm_plugin_api::async_trait;
use ogm_plugins::Library;
use ogm_protocol::actions::{ActionProvider, RemoteActionProvider};
use ogm_protocol::desktop::{Desktop, DesktopAction};
use ogm_protocol::extension::ExtensionInit;

const N: usize = 5_000;

struct NoDesktop;

#[async_trait]
impl Desktop for NoDesktop {
    async fn perform(&self, _: DesktopAction) -> Result<(), String> {
        Ok(())
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let desktop: Arc<dyn Desktop> = Arc::new(NoDesktop);
    let linked = ogm_plugin_actions::BuiltinActions::new(&ExtensionInit {
        init: Default::default(),
        desktop: desktop.clone(),
    });
    let library =
        Library::open(&ogm_plugins::testing::plugin_library("ogm-plugin-actions")).unwrap();
    let remote = RemoteActionProvider::new(
        Arc::new(library.create(Default::default()).await.unwrap()),
        desktop,
    );
    assert_eq!(linked.types().await, remote.types().await);

    println!("built-in action provider, {N} calls");
    common::header();
    let x = measure!(N, std::hint::black_box(linked.types().await));
    let y = measure!(N, std::hint::black_box(remote.types().await));
    common::row("provider `types`", x, y);
}
