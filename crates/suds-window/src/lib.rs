//! What the Suds window states and holds.
//!
//! The crate `suds-view` holds each figure of a view. This crate holds the text of each item
//! that the window draws from those figures. The Slint window and the macOS window both draw
//! these items, so the two state one text. The crate names no interface toolkit.

pub mod history;
mod items;
mod model;
pub mod plan;
pub mod present;

pub use items::{
    BuildItem, ClassItem, FactItem, FrameItem, KeptItem, OutcomeItem, PlanItem, RowItem, RunItem,
    StepItem, StoreItem, TileItem,
};
pub use model::{
    Changed, Drawn, Journal, Model, Outline, Page, PlanView, Reading, Reveal, Screen, Selection,
    Storage, now, reading, reading_reporting,
};
pub use suds_view::{Progress, Workstation};
