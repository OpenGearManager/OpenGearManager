// SPDX-License-Identifier: MIT
//! Try program handling on this desktop:
//! `cargo run -p ogm-desktop --example apps -- list|state|icon|open|close [<id>...]`.

use ogm_desktop::{AppRef, Desktop, DesktopAction, DesktopQuery, LocalDesktop};

#[tokio::main]
async fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let what = args.next().unwrap_or_else(|| "list".into());
    let apps: Vec<AppRef> = args
        .map(|id| AppRef {
            id,
            ..AppRef::default()
        })
        .collect();
    let desktop = LocalDesktop::new();
    match what.as_str() {
        "open" | "close" => {
            for a in apps {
                let action = match what.as_str() {
                    "open" => DesktopAction::OpenApp(a),
                    _ => DesktopAction::CloseApp(a),
                };
                desktop.perform(action).await?;
            }
        }
        "state" => println!("{}", desktop.query(DesktopQuery::AppStates(apps)).await?),
        "icon" => {
            for a in apps {
                println!("{}", desktop.query(DesktopQuery::AppIcon(a.id)).await?);
            }
        }
        _ => println!("{}", desktop.query(DesktopQuery::Apps).await?),
    }
    Ok(())
}
