//! Live text and shapes on top of the display's media.
//!
//! The firmware draws the text from a layout message (201) and later text
//! updates (300). Shapes are drawn on the PC and baked into the media.

pub mod firmware;
pub mod link;
pub mod model;
pub mod shapes;
pub mod text;
pub mod web_template;
