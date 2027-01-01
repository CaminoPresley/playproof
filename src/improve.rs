//! The loop that keeps good changes and undoes bad ones. OpenEvolve keeps the history and names the best.
use crate::{Context, Outcome};
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    anyhow::bail!("not built yet")
}
