//! Each item that the window draws, as plain text and values.
//!
//! The window of each system turns an item into its toolkit's own type. A tint is a colour as
//! `0xRRGGBB`, and a length is in the window's own points.

/// One class of development storage, with its share of the whole.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassItem {
    pub label: String,
    pub detail: String,
    pub share: f32,
    pub tint: u32,
}

/// One row of the outline: a project, or one of its checkouts beneath it.
#[derive(Debug, Clone, PartialEq)]
pub struct RowItem {
    pub project: bool,
    pub open: bool,
    pub name: String,
    pub caption: String,
    pub total: String,
    pub build: String,
    pub modified: String,
    pub share: f32,
    pub build_share: f32,
    pub state: String,
    pub state_rank: i32,
    pub tint: u32,
}

/// A project's frame on the storage map. The second rectangle is the build state's part.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameItem {
    pub id: i32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub bx: f32,
    pub by: f32,
    pub bw: f32,
    pub bh: f32,
    pub name: String,
    pub tip: String,
    pub labelled: bool,
    pub detailed: bool,
}

/// A checkout's tile on the storage map. The second rectangle is the build state's part.
#[derive(Debug, Clone, PartialEq)]
pub struct TileItem {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub bx: f32,
    pub by: f32,
    pub bw: f32,
    pub bh: f32,
    pub id: i32,
    pub name: String,
    pub tip: String,
    pub tint: u32,
}

/// One build directory of the selected checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildItem {
    pub path: String,
    pub ecosystem: String,
    pub size: String,
    pub modified: String,
}

/// One fact of the selection, with its label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactItem {
    pub label: String,
    pub value: String,
}

/// One removal of a reclaim plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub id: i32,
    pub name: String,
    pub caption: String,
    pub reason: String,
    pub size: String,
    pub included: bool,
    pub checkout: bool,
}

/// One reason that a plan keeps directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptItem {
    pub label: String,
    pub detail: String,
}

/// What a run did with one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeItem {
    pub path: String,
    pub detail: String,
    pub removed: bool,
}

/// One step of a run that the journal records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepItem {
    pub name: String,
    pub path: String,
    pub detail: String,
    pub done: bool,
}

/// One run that the journal records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunItem {
    pub id: i32,
    pub name: String,
    pub caption: String,
    pub size: String,
    pub state: String,
    pub rank: i32,
}

/// One row of the stores' pane: a group, or one of its stores beneath it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoreItem {
    pub id: String,
    pub path: String,
    pub size: String,
    pub budget: String,
    pub share: f32,
    pub over: bool,
    pub absent: bool,
    pub group: bool,
    pub open: bool,
}
