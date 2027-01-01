//! Add-on features, each its own program in its own folder.
use crate::{Context, Outcome};
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    anyhow::bail!("not built yet")
}
