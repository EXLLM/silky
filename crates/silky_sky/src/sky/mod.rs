//! 天空的离屏通道（见 lib.rs）

mod bundle;
mod consts;
mod geom;
mod input;
mod layout;
mod pass;
mod size;
mod state;
mod step;
mod trees;
mod uniform;

use bundle::*;
use consts::*;
use geom::*;
use layout::*;
use pass::*;
use size::*;

pub use input::{IceTune, Light, OpticsMask, SkyInput, SkyNoise};
pub use state::Sky;
pub(crate) use consts::{ATMOSPHERE, COMMON, HDR, MASK, PROBE_READ, TONEMAP};
pub(crate) use layout::{actor_source, world_layout};
pub(crate) use uniform::Uniform;

#[cfg(test)]
#[path = "sky_test.rs"]
mod tests;
