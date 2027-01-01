//! Where frame times come from. One file per system implements this.
use anyhow::Result;
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Seconds since the game started.
    pub at: f64,
    /// Milliseconds since the frame before.
    pub ms: f64,
}

pub trait FrameSource: Send {
    /// Short name for the report, such as `presentmon`.
    fn name(&self) -> &'static str;
    /// Adds what the game needs before it starts, such as environment variables.
    fn prepare(&mut self, _game: &mut Command) -> Result<()> {
        Ok(())
    }
    /// The game now runs as `pid`.
    fn started(&mut self, _pid: u32) -> Result<()> {
        Ok(())
    }
    /// The game has ended, or is about to be stopped. Returns every frame since the start.
    fn finish(self: Box<Self>) -> Result<Vec<Frame>>;
}
