//! A made-up desktop on Waycore, as a template for real ones (Waydesk).
//!
//! It has its own names (config in `~/.config/minidesk/`,
//! `XDG_CURRENT_DESKTOP=MiniDesk`) and its own default: the toy `cascade`
//! window manager instead of `floating`.
//!
//! Run it nested: `cargo run --example minidesk`.

use waycore::{Builder, Desktop};

fn main() -> anyhow::Result<()> {
    let desktop = Desktop::new("minidesk", "MiniDesk")
        .with_config_defaults(
            r#"
            [plugins]
            wm = "cascade"
            "#,
        )
        .map_err(anyhow::Error::msg)?;
    Builder::new(desktop)
        .plugins(waycore::builtin_plugins)
        .parse_args()?
        .run()
}
