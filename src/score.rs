//! One score for a game: does it build, does it pass, how clean and how fast is it.
use crate::{Context, Outcome};
use anyhow::Result;

#[derive(clap::Args)]
pub struct Args {}

pub fn run(_args: Args, _ctx: &Context) -> Result<Outcome> {
    anyhow::bail!("not built yet")
}
