//! Each item of the window's model as the interface's own type.

use slint::{Color, SharedString};
use suds_window as plain;

use crate::{
    BuildItem, ClassItem, FactItem, FrameItem, KeptItem, OutcomeItem, PlanItem, RowItem, RunItem,
    StepItem, StoreItem, TileItem,
};

fn text(value: &str) -> SharedString {
    SharedString::from(value)
}

/// The colour of a tint, which the model writes as `0xRRGGBB`.
fn color(rgb: u32) -> Color {
    Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub fn class(item: &plain::ClassItem) -> ClassItem {
    ClassItem {
        label: text(&item.label),
        detail: text(&item.detail),
        share: item.share,
        tint: color(item.tint),
    }
}

pub fn row(item: &plain::RowItem) -> RowItem {
    RowItem {
        project: item.project,
        open: item.open,
        name: text(&item.name),
        caption: text(&item.caption),
        total: text(&item.total),
        build: text(&item.build),
        modified: text(&item.modified),
        share: item.share,
        build_share: item.build_share,
        state: text(&item.state),
        state_rank: item.state_rank,
        tint: color(item.tint),
    }
}

pub fn frame(item: &plain::FrameItem) -> FrameItem {
    FrameItem {
        id: item.id,
        x: item.x,
        y: item.y,
        w: item.w,
        h: item.h,
        bx: item.bx,
        by: item.by,
        bw: item.bw,
        bh: item.bh,
        name: text(&item.name),
        tip: text(&item.tip),
        labelled: item.labelled,
        detailed: item.detailed,
    }
}

pub fn tile(item: &plain::TileItem) -> TileItem {
    TileItem {
        x: item.x,
        y: item.y,
        w: item.w,
        h: item.h,
        bx: item.bx,
        by: item.by,
        bw: item.bw,
        bh: item.bh,
        id: item.id,
        name: text(&item.name),
        tip: text(&item.tip),
        tint: color(item.tint),
    }
}

pub fn build(item: &plain::BuildItem) -> BuildItem {
    BuildItem {
        path: text(&item.path),
        ecosystem: text(&item.ecosystem),
        size: text(&item.size),
        modified: text(&item.modified),
    }
}

pub fn fact(item: &plain::FactItem) -> FactItem {
    FactItem {
        label: text(&item.label),
        value: text(&item.value),
    }
}

pub fn removal(item: &plain::PlanItem) -> PlanItem {
    PlanItem {
        id: item.id,
        name: text(&item.name),
        caption: text(&item.caption),
        reason: text(&item.reason),
        size: text(&item.size),
        included: item.included,
        checkout: item.checkout,
    }
}

pub fn kept(item: &plain::KeptItem) -> KeptItem {
    KeptItem {
        label: text(&item.label),
        detail: text(&item.detail),
    }
}

pub fn outcome(item: &plain::OutcomeItem) -> OutcomeItem {
    OutcomeItem {
        path: text(&item.path),
        detail: text(&item.detail),
        removed: item.removed,
    }
}

pub fn step(item: &plain::StepItem) -> StepItem {
    StepItem {
        name: text(&item.name),
        path: text(&item.path),
        detail: text(&item.detail),
        done: item.done,
    }
}

pub fn run(item: &plain::RunItem) -> RunItem {
    RunItem {
        id: item.id,
        name: text(&item.name),
        caption: text(&item.caption),
        size: text(&item.size),
        state: text(&item.state),
        rank: item.rank,
    }
}

pub fn store(item: &plain::StoreItem) -> StoreItem {
    StoreItem {
        id: text(&item.id),
        path: text(&item.path),
        size: text(&item.size),
        budget: text(&item.budget),
        share: item.share,
        over: item.over,
        absent: item.absent,
        group: item.group,
        open: item.open,
    }
}
