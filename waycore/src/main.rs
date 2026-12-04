//! The `waycore` binary: plain Waycore with its built-in plugins.
//!
//! A desktop built on Waycore writes the same few lines with its own
//! [`Desktop`](waycore::Desktop) and plugins; see the `waycore` library docs.

fn main() -> anyhow::Result<()> {
    waycore::Builder::new(waycore::Desktop::waycore())
        .plugins(waycore::builtin_plugins)
        .parse_args()?
        .run()
}
