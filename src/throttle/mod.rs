//! Runs a game on simulated weaker hardware or a bad network.
use crate::{Context, Outcome};
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    anyhow::bail!("not built yet")
}
